#![no_std]
#![no_main]
#![forbid(unsafe_code)]
extern crate alloc;
extern crate ostd;

use abi::cell_session::Status;
use abi::dir_handles::ViDirHandle;
use alloc::vec::Vec;
use ostd::child_context::{ChildContext, GrantSlot};
use ostd::clients::vfs::VFS_READ_CHUNK_MAX;
use ostd::clients::VfsClient;
use ostd::{io, syscall, ViError};
use terminal_sdk::stream::{Endpoint, EndpointRef, OperationRef};

ostd::cell_main!(cell_main);

const IS_A_DIRECTORY: &str = "is a directory";
const OUTSIDE_CWD: &str = "outside the working directory";
/// Exit status of a read the shell cancelled (Ctrl-C), as for the other stages.
const CANCELLED: usize = 130;

/// `cat [path | -]...` — print each file in order, or stdin when there is no path
/// (or for `-`).
///
/// A path is looked up in the boot image first (the kernel file route), then in the
/// VFS (`/data`, `/tmp`, mounts). A Cell the shell launched is sealed: the VFS
/// refuses path-named requests, so the file is reached by handle from the granted
/// working directory and must lie at or below it. A failed path is reported and the
/// rest still print; the status is the worst one.
fn cell_main() {
    let output = io::ProcessOutput::read_own().unwrap_or_else(|_| syscall::sys_exit(1));
    let context = ChildContext::read_own().ok();
    let argv = ostd::args();
    if argv.is_empty() {
        syscall::sys_exit(copy_stdin(&output, context.as_ref()));
    }
    let mut code = 0;
    for path in &argv {
        let status = match path.as_str() {
            "-" => copy_stdin(&output, context.as_ref()),
            "" => usage(&output),
            path => cat_path(&output, context.as_ref(), path),
        };
        if status == CANCELLED {
            syscall::sys_exit(CANCELLED);
        }
        code = code.max(status);
    }
    syscall::sys_exit(code);
}

fn usage(output: &io::ProcessOutput) -> usize {
    emit(output.stderr(), &[b"usage: cat [path | -]...\n"]);
    1
}

/// Copy the Stdin grant to stdout until end of stream.
fn copy_stdin(output: &io::ProcessOutput, context: Option<&ChildContext>) -> usize {
    let Some(input) = context.and_then(stdin_endpoint) else {
        return usage(output);
    };
    let mut buf = [0u8; 512];
    loop {
        match input.read(&mut buf, u64::MAX) {
            Ok(count) => emit(output.stdout(), &[&buf[..count]]),
            Err(Status::Eof) => return 0,
            Err(Status::Cancelled | Status::Revoked) => return CANCELLED,
            Err(_) => {
                emit(output.stderr(), &[b"cat: stdin: read failed\n"]);
                return 1;
            }
        }
    }
}

/// The endpoint the parent delegated as stdin, if any.
fn stdin_endpoint(context: &ChildContext) -> Option<Endpoint> {
    let operation = OperationRef::from_raw(context.operation()).ok()?;
    let grant = context
        .grants()
        .find(|grant| grant.slot == GrantSlot::Stdin && grant.kind == 1)?;
    Some(Endpoint::new(
        EndpointRef::from_raw(grant.object).ok()?,
        operation,
    ))
}

fn cat_path(output: &io::ProcessOutput, context: Option<&ChildContext>, path: &str) -> usize {
    let mut from_boot = false;
    if let Ok(fd) = syscall::sys_open(path) {
        let mut buf = [0u8; 512];
        let mut total = 0usize;
        loop {
            match syscall::sys_read(fd, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    emit(output.stdout(), &[&buf[..n]]);
                    total += n;
                }
                Err(_) => break,
            }
        }
        syscall::sys_close(fd);
        if total > 0 {
            return 0;
        }
        from_boot = true;
    }
    // Nothing came from the boot image: an empty file there, or a directory the
    // kernel route opens and reads as empty (`/data`). The VFS tells them apart.
    match vfs_cat(output, context, path) {
        Ok(()) => 0,
        Err(why) if from_boot && why != IS_A_DIRECTORY => 0,
        Err(why) => {
            emit(
                output.stderr(),
                &[b"cat: ", path.as_bytes(), b": ", why.as_bytes(), b"\n"],
            );
            1
        }
    }
}

/// Stream `path` (absolute, or relative to the working directory) from the VFS.
fn vfs_cat(
    output: &io::ProcessOutput,
    context: Option<&ChildContext>,
    path: &str,
) -> Result<(), &'static str> {
    let cwd = context
        .and_then(|c| core::str::from_utf8(c.cwd()).ok())
        .filter(|cwd| cwd.starts_with('/'))
        .unwrap_or("/");
    let target = components(cwd, path);
    let mut vfs = VfsClient::new();
    match context.and_then(ChildContext::cwd_grant) {
        Some(grant) => {
            let here = components("/", cwd);
            let below = target.strip_prefix(here.as_slice()).ok_or(OUTSIDE_CWD)?;
            read_below(&mut vfs, output, ViDirHandle(grant.id), below)
        }
        // Launched without a working-directory grant: not sealed, so the root opens.
        None => {
            let root = vfs.open_root_dir("/").map_err(reason)?;
            let result = read_below(&mut vfs, output, root, &target);
            let _ = vfs.close_dir(root);
            result
        }
    }
}

/// Names of `path` from `/`, resolved against `cwd` when relative, with `.` and `..`
/// folded (`..` at the root stays there).
fn components<'a>(cwd: &'a str, path: &'a str) -> Vec<&'a str> {
    let base = if path.starts_with('/') { "" } else { cwd };
    let mut names = Vec::new();
    for name in base.split('/').chain(path.split('/')) {
        match name {
            "" | "." => {}
            ".." => {
                names.pop();
            }
            name => names.push(name),
        }
    }
    names
}

/// Open the parents of `names` below `base` and stream the last one.
fn read_below(
    vfs: &mut VfsClient,
    output: &io::ProcessOutput,
    base: ViDirHandle,
    names: &[&str],
) -> Result<(), &'static str> {
    let Some((name, parents)) = names.split_last() else {
        return Err(IS_A_DIRECTORY);
    };
    let mut dir = base;
    // First handle derived from `base`; closing it revokes every later one.
    let mut derived = None;
    let mut result = Ok(());
    for parent in parents {
        match vfs.open_dir(dir, parent) {
            Ok(sub) => {
                derived.get_or_insert(sub);
                dir = sub;
            }
            Err(error) => {
                result = Err(reason(error));
                break;
            }
        }
    }
    if result.is_ok() {
        result = read_file(vfs, output, dir, name);
    }
    if let Some(first) = derived {
        let _ = vfs.close_dir(first);
    }
    result
}

fn read_file(
    vfs: &mut VfsClient,
    output: &io::ProcessOutput,
    dir: ViDirHandle,
    name: &str,
) -> Result<(), &'static str> {
    if vfs.stat_at(dir, name).map_err(reason)?.1 {
        return Err(IS_A_DIRECTORY);
    }
    let file = vfs.open_file_at(dir, name).map_err(reason)?;
    let mut buf = [0u8; VFS_READ_CHUNK_MAX];
    let mut offset = 0u64;
    let result = loop {
        match vfs.read_chunk(file, offset, &mut buf) {
            Ok(0) => break Ok(()),
            Ok(count) => {
                emit(output.stdout(), &[&buf[..count]]);
                offset += count as u64;
            }
            Err(error) => break Err(reason(error)),
        }
    };
    let _ = vfs.close_file(file);
    result
}

/// The VFS reports a missing entry as `IO`.
fn reason(error: ViError) -> &'static str {
    match error {
        ViError::PermissionDenied => "permission denied",
        ViError::NotSupported => "not supported",
        ViError::OutOfMemory => "out of memory",
        _ => "file not found",
    }
}

fn emit(stream: &io::OutputStream, parts: &[&[u8]]) {
    let deadline = match ostd::session::monotonic_ns()
        .ok()
        .and_then(|now| now.checked_add(30_000_000_000))
    {
        Some(deadline) if deadline != u64::MAX => deadline,
        _ => syscall::sys_exit(1),
    };
    for bytes in parts {
        if stream.write_all(bytes, deadline).is_err() {
            syscall::sys_exit(1);
        }
    }
}
