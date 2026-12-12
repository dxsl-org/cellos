//! Typed IPC request dispatch — decodes one `VfsRequest` and produces the
//! `VfsResponse`, routing filesystem ops through the MountTable.
//!
//! Cross-cutting policy lives here, not in backends: AccessTable authorization,
//! quota accounting (net-delta on overwrite), async-read pending table, and
//! zero-copy grant I/O.

use wire::proto::vfs::VfsError;

use crate::caller::Caller;
use crate::manager::VfsManager;

/// Handle one decoded request on behalf of a caller the kernel has attested.
///
/// `caller` is `None` when the kernel did not vouch for the sender — an
/// unattested delivery path, or a sender that died before it could be resolved.
/// Every request is then refused: a service that guesses at an identity is a
/// service with no authorization at all, and "some cell that owns nothing" is not
/// a safe guess, because owning nothing still reads everything that is unowned.
///
/// `resp_buf` backs `VfsResponse::Data` payloads, so the response borrows it;
/// callers encode before reusing the buffer.
pub fn handle_request<'a>(
    vfs: &mut VfsManager,
    buf: &[u8],
    caller: Option<Caller>,
    resp_buf: &'a mut [u8; wire::ipc::IPC_BUF_SIZE],
) -> wire::ipc::VfsResponse<'a> {
    let Some(caller) = caller else {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    };

    // Settle what the kernel says this cell inherited before acting on anything
    // it sent. The answer decides both what it holds and whether it may still
    // name a path, and a cell that reached its first request before the second
    // answer landed would be one path-string operation ahead of the seal.
    crate::dir_admission::admit(vfs, caller);
    if !crate::prepared_cwd::ready(vfs, caller) {
        return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
    }

    // Decode typed request; `take_from_bytes` tolerates trailing bytes in the
    // receive buffer — both zeros left by a previous message and the kernel's
    // caller-identity trailer at the very end.
    let req = match wire::ipc::decode::<wire::ipc::VfsRequest>(buf) {
        Ok(r) => r,
        Err(_) => return wire::ipc::VfsResponse::Err(VfsError::Malformed as u8),
    };

    if let wire::ipc::VfsRequest::PreparedChildV1(record) = req {
        return crate::prepared_cwd::handle(vfs, caller, record, resp_buf);
    }

    // Centrally deny any mutating request from a caller lacking VfsMutate authority
    // BEFORE path sealing, handle resolution, or backend work. There is no
    // exception: the machine-pin Cell that writes `/srv/.cellos-machine` holds W.
    if req.requires_mutation_authority() && !caller.may_mutate() {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }
    // A cell that has given up path strings is refused here, before the request
    // reaches an arm that could serve it. Refusing at the entry rather than in
    // each arm is what makes the guarantee hold for every path-addressed
    // operation, including any added later.
    if req.is_path_addressed() && vfs.dirs.is_sealed(caller) {
        return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
    }

    // A source may not disappear between issuer sealing and kernel commit.
    // Abort-if-uncommitted linearizes against commit before the revoke walks
    // the existing directory lineage.
    if let wire::ipc::VfsRequest::CloseDir { dir } = req {
        if !crate::prepared_cwd::before_revoke(vfs, caller, dir) {
            return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
        }
    }

    // Tombstones keep their bytes so every later request keeps its discriminant;
    // they are unsupported. Phase 12 (CP1 W3): the SSH host-trust store moved to KMS.
    // `GetFileRetired` answered a raw pointer into VFS memory, which no domain
    // outside this cell's address space may hold; files are read via `ReadFileGrant`.
    if matches!(
        req,
        wire::ipc::VfsRequest::GetFileRetired(_)
            | wire::ipc::VfsRequest::TrustLookup { .. }
            | wire::ipc::VfsRequest::TrustChallenge { .. }
            | wire::ipc::VfsRequest::TrustCommit { .. }
    ) {
        return wire::ipc::VfsResponse::Err(VfsError::Unsupported as u8);
    }
    if let Some(resp) = crate::save::handle(vfs, caller, &req) {
        return resp;
    }
    if let Some(resp) = crate::dispatch_paths::handle_path_request(vfs, caller, &req) {
        return resp;
    }

    match req {
        wire::ipc::VfsRequest::ListDir(p) => {
            if !vfs.access.can_read(caller, p) {
                return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
            }
            if !vfs.healthy(p) {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            }
            if !matches!(vfs.stat(p), Ok(Some((_, true)))) {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            }
            let listed = vfs.list_dir(p, resp_buf);
            if !vfs.healthy(p) {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            }
            let Ok(n) = listed else {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            };
            wire::ipc::VfsResponse::Data(&resp_buf[..n])
        }
        // The stored text only: the VFS never resolves a link.
        wire::ipc::VfsRequest::ReadLink(p) => {
            if !vfs.access.can_read(caller, p) {
                return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
            }
            match vfs.read_link(p) {
                Ok(target) if target.len() <= resp_buf.len() => {
                    resp_buf[..target.len()].copy_from_slice(target.as_bytes());
                    wire::ipc::VfsResponse::Data(&resp_buf[..target.len()])
                }
                Ok(_) => wire::ipc::VfsResponse::Err(VfsError::Io as u8),
                Err(error) => wire::ipc::VfsResponse::Err(error.wire()),
            }
        }
        wire::ipc::VfsRequest::ReadAsync { path } => {
            // Authorize BEFORE reading: the read happens now (the disk backend is
            // still blocking) and `Poll` only hands over what was already read, so
            // this is the only point where the path is known.
            if !vfs.access.can_read(caller, path) {
                return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
            }
            // A handle records durable state against the caller, so it needs a
            // caller that cannot be confused with a later one.
            if !caller.may_own_state() {
                return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
            }
            // Refused before the read and before any lease, so a full table
            // costs neither heap nor a `/srv` key.
            if !vfs.pending.has_room(caller) {
                return wire::ipc::VfsResponse::Err(VfsError::Quota as u8);
            }
            if !vfs.healthy(path) {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            }
            let Ok(Some((size, false))) = vfs.stat(path) else {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            };
            let lease = if path.starts_with("/srv") {
                let Ok(k) = crate::namespace::NamespaceKey::parse(path) else {
                    return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
                };
                let Ok(l) = vfs.ledger.acquire_service_handle(&k) else {
                    return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
                };
                Some(l)
            } else {
                None
            };
            // `Poll` delivers one frame, so only that prefix is ever read.
            let len = usize::try_from(size).map_or(crate::pending::POLL_PAYLOAD, |size| {
                size.min(crate::pending::POLL_PAYLOAD)
            });
            let mut data = alloc::vec![0u8; len];
            let read = vfs.read_exact_at(path, 0, &mut data);
            if !vfs.healthy(path) {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            }
            // A read that failed part way is an error, never a short handle.
            if read.is_err() {
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            }
            match vfs.pending.insert(caller, path, data, lease) {
                Some(handle) => wire::ipc::VfsResponse::PendingHandle(handle),
                None => wire::ipc::VfsResponse::Err(VfsError::Quota as u8),
            }
        }

        wire::ipc::VfsRequest::Poll { handle } => {
            // With a synchronous backend data is always ready on first poll.
            //
            // Two independent checks, in this order.  Ownership first: a handle
            // owned by another cell is refused with the same code as a stale one,
            // so sweeping the sequential handle space reveals nothing about other
            // cells.  Then the path rules again — the slot stores the path it was
            // filled from, because the authorization at `ReadAsync` time proves
            // only what policy said then, and a slot can outlive a rule change.
            let readable = match vfs.pending.owned_path(caller, handle) {
                Some(path) => vfs.access.can_read(caller, path),
                None => return wire::ipc::VfsResponse::Err(VfsError::Handle as u8),
            };
            if !readable {
                return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
            }
            if !vfs
                .pending
                .owned_path(caller, handle)
                .is_some_and(|path| vfs.healthy(path))
            {
                let _ = vfs.pending.poll(caller, handle);
                return wire::ipc::VfsResponse::Err(VfsError::Io as u8);
            }
            match vfs.pending.poll(caller, handle) {
                Some(data) => {
                    // Cap at 480, not resp_buf.len(): the reply must still fit
                    // the 512-byte IPC frame AFTER the postcard envelope. A
                    // full 512-byte payload made encode fail and the client
                    // saw an empty reply (surfaced by /bin ELF reads).
                    let n = data.len().min(crate::pending::POLL_PAYLOAD);
                    resp_buf[..n].copy_from_slice(&data[..n]);
                    wire::ipc::VfsResponse::Data(&resp_buf[..n])
                }
                None => wire::ipc::VfsResponse::Err(VfsError::Handle as u8),
            }
        }

        // ── Zero-Copy Grant I/O (Storage 2.0) ──────────────────────────────
        wire::ipc::VfsRequest::ReadGrant {
            cap,
            offset,
            size,
            grant,
        } => crate::grant_read::read_grant(vfs, caller, cap, offset, size, grant),

        wire::ipc::VfsRequest::WriteGrant {
            cap,
            offset,
            grant,
            bytes,
        } => {
            if !caller.may_mutate() {
                return wire::ipc::VfsResponse::Err(VfsError::Denied as u8);
            }
            crate::grant_write::write(vfs, caller, cap, offset, grant, bytes)
        }

        wire::ipc::VfsRequest::ReadFileGrant { path, grant, max } => {
            crate::grant_read::read_file_grant(vfs, caller, path, grant, max)
        }

        // ── Directory capabilities ──────────────────────────────────────────
        // Grouped and delegated: these arms share a resolution step that has no
        // counterpart above, and interleaving them would put the two addressing
        // models in one match where a reader has to check which one each arm is
        // in.
        wire::ipc::VfsRequest::WriteHandleGrant { .. }
        | wire::ipc::VfsRequest::SyncHandle { .. }
        | wire::ipc::VfsRequest::WriteAt { .. }
        | wire::ipc::VfsRequest::UnlinkAt { .. }
        | wire::ipc::VfsRequest::MkdirAt { .. }
        | wire::ipc::VfsRequest::RmdirAt { .. }
        | wire::ipc::VfsRequest::RenameAt { .. }
            if !caller.may_mutate() =>
        {
            wire::ipc::VfsResponse::Err(VfsError::Denied as u8)
        }

        wire::ipc::VfsRequest::OpenRootDir { .. }
        | wire::ipc::VfsRequest::OpenDir { .. }
        | wire::ipc::VfsRequest::ReadAt { .. }
        | wire::ipc::VfsRequest::WriteAt { .. }
        | wire::ipc::VfsRequest::StatAt { .. }
        | wire::ipc::VfsRequest::ListAt { .. }
        | wire::ipc::VfsRequest::ListAtPage { .. }
        | wire::ipc::VfsRequest::FileHandleState { .. }
        | wire::ipc::VfsRequest::UnlinkAt { .. }
        | wire::ipc::VfsRequest::CloseDir { .. }
        | wire::ipc::VfsRequest::SealPaths
        | wire::ipc::VfsRequest::OpenFileAt { .. }
        | wire::ipc::VfsRequest::ReadFileHandle { .. }
        | wire::ipc::VfsRequest::CloseFile { .. }
        | wire::ipc::VfsRequest::ReadHandleGrant { .. }
        | wire::ipc::VfsRequest::WriteHandleGrant { .. }
        | wire::ipc::VfsRequest::SyncHandle { .. }
        | wire::ipc::VfsRequest::MkdirAt { .. }
        | wire::ipc::VfsRequest::RmdirAt { .. }
        | wire::ipc::VfsRequest::RenameAt { .. } => {
            crate::dispatch_dirs::handle(vfs, caller, &req, resp_buf)
        }
        _ => wire::ipc::VfsResponse::Err(VfsError::Malformed as u8),
    }
}

#[cfg(test)]
mod tests {
    use abi::caller_identity::CALLER_FLAG_NET_CONNECT;
    use abi::cell_session::ObjectRefV1;
    use types::CellId;
    use wire::ipc::{VfsRequest, VfsResponse, IPC_BUF_SIZE};
    use wire::proto::vfs::VfsError;

    use crate::caller::Caller;
    use crate::manager::VfsManager;

    /// Phase 12 W3: the host-trust store lives in KMS; the tombstones answer Unsupported
    /// (byte 6) to every caller, including one holding the outbound-connect right.
    #[test]
    fn trust_tombstones_answer_unsupported() {
        let caller = Caller {
            flags: CALLER_FLAG_NET_CONNECT,
            ..Caller::principal(CellId(91), 1)
        };
        let mut vfs = VfsManager::new();
        let _ = vfs.dirs.on_contact(caller);
        vfs.dirs.mark_attested(caller);
        let session = ObjectRefV1 {
            id: 41,
            generation: 3,
        };
        for req in [
            VfsRequest::TrustLookup {
                host: "h",
                port: 22,
                algorithm: "ssh-ed25519",
                key: b"k",
            },
            VfsRequest::TrustChallenge {
                host: "h",
                port: 22,
                algorithm: "ssh-ed25519",
                key: b"k",
                session,
                epoch: 4,
            },
            VfsRequest::TrustCommit { challenge: session },
        ] {
            let mut request = [0u8; IPC_BUF_SIZE];
            wire::ipc::encode(&req, &mut request).expect("request fits");
            let mut resp_buf = [0u8; IPC_BUF_SIZE];
            let resp = super::handle_request(&mut vfs, &request, Some(caller), &mut resp_buf);
            assert!(
                matches!(resp, VfsResponse::Err(code) if code == VfsError::Unsupported as u8),
                "{req:?}: {resp:?}"
            );
        }
        assert_eq!(VfsError::Unsupported as u8, 6);
    }

    /// The retired raw-pointer read answers Unsupported for a readable file, both
    /// before and after the caller seals its paths: no request can yield an address
    /// inside the VFS cell.
    #[test]
    fn get_file_tombstone_answers_unsupported() {
        let caller = Caller {
            flags: abi::caller_identity::CALLER_FLAG_VFS_MUTATE,
            ..Caller::principal(CellId(92), 1)
        };
        let mut vfs = VfsManager::new();
        let _ = vfs.dirs.on_contact(caller);
        vfs.dirs.mark_attested(caller);
        let send = |vfs: &mut VfsManager, req: &VfsRequest<'_>| {
            let mut request = [0u8; IPC_BUF_SIZE];
            wire::ipc::encode(req, &mut request).expect("request fits");
            let mut resp_buf = [0u8; IPC_BUF_SIZE];
            let resp = super::handle_request(vfs, &request, Some(caller), &mut resp_buf);
            format!("{resp:?}")
        };
        let write = VfsRequest::Write {
            path: "/tmp/retired.txt",
            content: b"contents",
        };
        assert_eq!(send(&mut vfs, &write), "Ok");
        let unsupported = format!("{:?}", VfsResponse::Err(VfsError::Unsupported as u8));
        let get = VfsRequest::GetFileRetired("/tmp/retired.txt");
        assert_eq!(send(&mut vfs, &get), unsupported);
        assert_eq!(send(&mut vfs, &VfsRequest::SealPaths), "Ok");
        assert_eq!(send(&mut vfs, &get), unsupported);
    }
}
