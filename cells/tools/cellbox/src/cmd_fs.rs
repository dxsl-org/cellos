//! Filesystem-oriented shell built-ins: wc, head, tail, mkdir, rm, rmdir, touch.
//!
//! VFS-write operations (mkdir, rm, rmdir) send IPC to the VFS service cell
//! resolved via `ostd::service::provider_tid`.  Read operations use the kernel's `sys_open`/`sys_read` path,
//! gated by [`bootfs_fallback_allowed`] so a VFS refusal is never bypassed.

use ostd::prelude::*;
use ostd::syscall;

/// Resolve the live VFS service tid via the service registry.
/// Spins (yield-looping) until init has registered vfs — safe at startup
/// because init spawns vfs before shell and vfs registers before yielding.
fn vfs_endpoint() -> usize {
    use abi::syscall::service;
    loop {
        if let Some(tid) = ostd::service::provider_tid(service::VFS) {
            return tid;
        }
        ostd::task::yield_now();
    }
}

/// 5 s: one VFS `ListDir`, which may read a directory from disk.
const VFS_LIST_CALL_TICKS: u64 = 500;

// ─── Helpers ──────────────────────────────────────────────────────────────────

/// Return VFS metadata for a path without reading its contents.
pub(crate) fn stat_file_vfs(path: &str) -> Option<(usize, bool)> {
    let mut vfs = ostd::clients::VfsClient::new();
    match vfs.stat(path) {
        Ok((size, is_dir)) => usize::try_from(size).ok().map(|size| (size, is_dir)),
        Err(_) => None,
    }
}

/// Whether the VFS answers "no such entry" for `path`. A refusal or no answer is not
/// absence: the caller still reports the launch failure as it was.
pub(crate) fn program_absent(path: &str) -> bool {
    let mut vfs = ostd::clients::VfsClient::new();
    matches!(vfs.stat(path), Err(ViError::IO))
}

/// Whether the kernel BootFS (VIFS1) route may serve `path`. That route skips the VFS
/// caller/path policy, so it is used only when the VFS itself permits the read or answers
/// "no such entry" (`IO`); a VFS refusal, or no VFS answer at all, never falls through.
pub(crate) fn bootfs_fallback_allowed(path: &str) -> bool {
    let resolved = resolve_shell_path(path);
    let mut vfs = ostd::clients::VfsClient::new();
    matches!(vfs.stat(&resolved), Ok(_) | Err(ViError::IO))
}

/// Largest file the whole-file readers (`wc`, `head`, `tail`, `sort`, `uniq`, `awk`, `cp`)
/// load through the VFS.
const READ_MAX: usize = 1024 * 1024;

/// Read the entire contents of `path` into a Vec<u8>: through the VFS first (it serves
/// `/data`, `/srv` and the mounts), else the kernel BootFS (`/bin`, `/etc`) where the VFS
/// permits that fallback.
fn read_file_bytes(path: &str) -> ViResult<Vec<u8>> {
    let resolved = resolve_shell_path(path);
    if let Ok(bytes) = read_file_vfs_owned(&resolved, READ_MAX) {
        return Ok(bytes);
    }
    if !bootfs_fallback_allowed(path) {
        return Err(ViError::PermissionDenied);
    }
    let fd = syscall::sys_open(path).map_err(|_| ViError::NotFound)?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        match syscall::sys_read(fd, &mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    syscall::sys_close(fd);
    Ok(bytes)
}

/// Collect all newline-terminated lines from `data` into a Vec of str slices.
fn collect_lines(data: &[u8]) -> Vec<&str> {
    let text = core::str::from_utf8(data).unwrap_or("");
    text.lines().collect()
}

/// Send a typed VfsRequest to the VFS cell and return whether it succeeded.
fn vfs_req_ok(req: &wire::ipc::VfsRequest<'_>) -> bool {
    // Spec 17 §9 compliant exemplar: service_call_typed recvs MASKED to the VFS
    // tid (a wildcard recv here once decoded a queued keystroke as the reply —
    // "vwrite failed" while the write succeeded — and desynced every later VFS
    // exchange) and surfaces failure as a typed IpcError rather than emptiness.
    let mut send_buf = [0u8; 512];
    let mut reply = [0u8; 64];
    matches!(
        ostd::ipc::service_call_typed::<_, wire::ipc::VfsResponse>(
            vfs_endpoint(),
            req,
            &mut send_buf,
            &mut reply,
        ),
        Ok(wire::ipc::VfsResponse::Ok)
    )
}

// ─── wc ───────────────────────────────────────────────────────────────────────

/// `wc` columns, in the fixed order they print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WcCols {
    lines: bool,
    words: bool,
    bytes: bool,
}

/// `[-l] [-w] [-c] [-lwc…] [file]` → (columns, file operand or `""` for stdin). No
/// column flag means all three. A flag outside `lwc` is `Err` with the letter.
fn wc_args<'a>(words: impl IntoIterator<Item = &'a str>) -> Result<(WcCols, &'a str), char> {
    let mut cols = WcCols {
        lines: false,
        words: false,
        bytes: false,
    };
    let mut path = "";
    for word in words {
        match word.strip_prefix('-') {
            Some(letters) if !letters.is_empty() && path.is_empty() => {
                for c in letters.chars() {
                    match c {
                        'l' => cols.lines = true,
                        'w' => cols.words = true,
                        'c' => cols.bytes = true,
                        _ => return Err(c),
                    }
                }
            }
            _ if path.is_empty() => path = word,
            _ => {}
        }
    }
    if !(cols.lines || cols.words || cols.bytes) {
        cols = WcCols {
            lines: true,
            words: true,
            bytes: true,
        };
    }
    Ok((cols, path))
}

/// The `wc` output line for `data`: the selected counts, then the label (a file
/// name, empty for stdin), space separated.
fn wc_line(data: &[u8], cols: WcCols, label: &str) -> String {
    let mut out = String::new();
    if cols.lines {
        out.push_str(&alloc::format!(
            "{} ",
            data.iter().filter(|&&b| b == b'\n').count()
        ));
    }
    if cols.words {
        let words = data
            .split(|b| b == &b' ' || b == &b'\n' || b == &b'\t')
            .filter(|w| !w.is_empty())
            .count();
        out.push_str(&alloc::format!("{} ", words));
    }
    if cols.bytes {
        out.push_str(&alloc::format!("{} ", data.len()));
    }
    out.push_str(label);
    out.push('\n');
    out
}

/// `wc [-l] [-w] [-c] [file]` — print line, word and byte counts (all three when no
/// flag picks some).
///
/// When called without a file (in a pipeline), reads from `shell_stdin()`.
pub fn cmd_wc(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let (cols, path) = match wc_args(args) {
        Ok(parsed) => parsed,
        Err(flag) => {
            crate::executor::shell_stderrln(&alloc::format!(
                "wc: invalid option -- '{}' (usage: wc [-l] [-w] [-c] [file])",
                flag
            ));
            return Err(ViError::InvalidInput);
        }
    };
    let owned;
    let data: &[u8] = if path.is_empty() {
        owned = crate::executor::shell_stdin();
        if owned.is_empty() {
            crate::executor::shell_println("Usage: wc [-l] [-w] [-c] [file]");
            return Ok(());
        }
        &owned
    } else {
        owned = read_file_bytes(path).map_err(|_| {
            crate::executor::shell_stderr("wc: cannot open '");
            crate::executor::shell_stderr(path);
            crate::executor::shell_stderrln("'");
            ViError::NotFound
        })?;
        &owned
    };
    crate::executor::shell_print(&wc_line(data, cols, path));
    Ok(())
}

// ─── head / tail ──────────────────────────────────────────────────────────────

/// Default line count of `head` and `tail`.
const HEAD_TAIL_LINES: usize = 10;

/// `[-n N | -nN | -N] [file]` → (line count, file operand or `""` for stdin).
/// A count that does not parse is `Err` with the offending word.
fn head_tail_args<'a>(
    words: impl IntoIterator<Item = &'a str>,
) -> Result<(usize, &'a str), &'a str> {
    let mut n = HEAD_TAIL_LINES;
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let count = match word {
            "-n" => words.next().ok_or(word)?,
            _ if word.starts_with("-n") => &word[2..],
            _ if word.len() > 1 && word.starts_with('-') => &word[1..],
            _ => return Ok((n, word)),
        };
        n = count.parse().map_err(|_| count)?;
    }
    Ok((n, ""))
}

/// Shared body of `head` and `tail`: a file operand, else the pipe stdin.
fn head_tail(
    name: &str,
    args: crate::text_engine::args::LegacyArgs<'_>,
    pick: fn(Vec<&str>, usize) -> Vec<&str>,
) -> ViResult<()> {
    let (n, path) = match head_tail_args(args) {
        Ok(parsed) => parsed,
        Err(word) => {
            crate::executor::shell_stderrln(&alloc::format!(
                "{}: invalid number of lines: '{}'",
                name,
                word
            ));
            return Err(ViError::InvalidInput);
        }
    };
    let data = if path.is_empty() {
        let stdin = crate::executor::shell_stdin();
        if stdin.is_empty() {
            crate::executor::shell_println(&alloc::format!("Usage: {} [-n N] [file]", name));
            return Ok(());
        }
        stdin
    } else {
        read_file_bytes(path).map_err(|_| {
            crate::executor::shell_stderrln(&alloc::format!("{}: cannot open '{}'", name, path));
            ViError::NotFound
        })?
    };
    for line in pick(collect_lines(&data), n) {
        crate::executor::shell_println(line);
    }
    Ok(())
}

/// The first `n` of `lines`.
fn first_lines(mut lines: Vec<&str>, n: usize) -> Vec<&str> {
    lines.truncate(n);
    lines
}

/// The last `n` of `lines`.
fn last_lines(mut lines: Vec<&str>, n: usize) -> Vec<&str> {
    let start = lines.len().saturating_sub(n);
    lines.drain(..start);
    lines
}

/// `head [-n N] [file]` — print the first N lines (default 10) of a file or the pipe.
pub fn cmd_head(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    head_tail("head", args, first_lines)
}

/// `tail [-n N] [file]` — print the last N lines (default 10) of a file or the pipe.
pub fn cmd_tail(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    head_tail("tail", args, last_lines)
}

// ─── Path Resolution ──────────────────────────────────────────────────────────

/// Resolve a user-supplied path against the current shell CWD. An unreadable CWD
/// resolves a relative path against `/` (and an empty path is `/`); callers that
/// must not guess a directory (`rg` search roots) use [`resolve_path_from`] with a
/// CWD they read themselves.
pub(crate) fn resolve_shell_path(path: &str) -> String {
    if path.is_empty() {
        return crate::cmd_cwd::get_shell_cwd().unwrap_or_else(|_| String::from("/"));
    }
    let cwd = if path.starts_with('/') {
        String::new()
    } else {
        crate::cmd_cwd::get_shell_cwd().unwrap_or_default()
    };
    resolve_path_from(&cwd, path)
}

/// The canonical absolute form of `path` resolved against `cwd`: empty and `.`
/// components dropped, `..` folded (never above `/`), no trailing `/` except for
/// `/` itself. An absolute `path` ignores `cwd`.
pub(crate) fn resolve_path_from(cwd: &str, path: &str) -> String {
    let mut out = String::from("/");
    if !path.starts_with('/') {
        push_components(&mut out, cwd);
    }
    push_components(&mut out, path);
    out
}

fn push_components(out: &mut String, path: &str) {
    for comp in path.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if out.len() > 1 {
                    let slash = out.rfind('/').unwrap_or(0);
                    out.truncate(slash.max(1));
                }
            }
            c => {
                if out.len() > 1 {
                    out.push('/');
                }
                out.push_str(c);
            }
        }
    }
}

// ─── mkdir ────────────────────────────────────────────────────────────────────

/// `mkdir [-p] [-v] <path>...` — create a new directory via VFS IPC.
pub fn cmd_mkdir(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut parents = false;
    let mut verbose = false;
    let mut paths = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            for c in arg.chars().skip(1) {
                match c {
                    'p' => parents = true,
                    'v' => verbose = true,
                    _ => {}
                }
            }
        } else {
            paths.push(arg);
        }
    }
    if paths.is_empty() {
        crate::executor::shell_stderrln("Usage: mkdir [-p] [-v] <path>...");
        return Ok(());
    }
    for path in paths {
        let resolved = resolve_shell_path(path);
        if parents {
            let mut prefix = String::new();
            for part in resolved.split('/').filter(|p| !p.is_empty()) {
                prefix.push('/');
                prefix.push_str(part);
                if matches!(stat_file_vfs(&prefix), Some((_, true))) {
                    continue;
                }
                if vfs_req_ok(&wire::ipc::VfsRequest::Mkdir(&prefix)) && verbose {
                    crate::executor::shell_println(&alloc::format!(
                        "mkdir: created directory '{prefix}'"
                    ));
                }
            }
        } else if vfs_req_ok(&wire::ipc::VfsRequest::Mkdir(&resolved)) {
            if verbose {
                crate::executor::shell_println(&alloc::format!(
                    "mkdir: created directory '{path}'"
                ));
            }
        } else {
            crate::executor::shell_stderr("mkdir: cannot create directory '");
            crate::executor::shell_stderr(path);
            crate::executor::shell_stderrln("'");
        }
    }
    Ok(())
}

// ─── rmdir ────────────────────────────────────────────────────────────────────

/// `rmdir [-p] [-v] <path>...` — remove empty directories via VFS IPC.
pub fn cmd_rmdir(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut parents = false;
    let mut verbose = false;
    let mut paths = Vec::new();

    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            for c in arg.chars().skip(1) {
                match c {
                    'p' => parents = true,
                    'v' => verbose = true,
                    _ => {}
                }
            }
        } else {
            paths.push(arg);
        }
    }

    if paths.is_empty() {
        crate::executor::shell_stderrln("Usage: rmdir [-p] [-v] <path>...");
        return Ok(());
    }

    for path in paths {
        if parents {
            let mut cur = path;
            while !cur.is_empty() && cur != "/" && cur != "." {
                let resolved = resolve_shell_path(cur);
                if vfs_req_ok(&wire::ipc::VfsRequest::Rmdir(&resolved)) {
                    if verbose {
                        crate::executor::shell_println(&alloc::format!(
                            "rmdir: removing directory, '{cur}'"
                        ));
                    }
                } else {
                    crate::executor::shell_stderr("rmdir: failed to remove '");
                    crate::executor::shell_stderr(cur);
                    crate::executor::shell_stderrln("' (not empty, protected, or not found)");
                    break;
                }
                let trimmed = cur.trim_end_matches('/');
                if let Some(pos) = trimmed.rfind('/') {
                    if pos == 0 {
                        cur = "/";
                    } else {
                        cur = &trimmed[..pos];
                    }
                } else {
                    break;
                }
            }
        } else {
            let resolved = resolve_shell_path(path);
            if vfs_req_ok(&wire::ipc::VfsRequest::Rmdir(&resolved)) {
                if verbose {
                    crate::executor::shell_println(&alloc::format!(
                        "rmdir: removing directory, '{path}'"
                    ));
                }
            } else {
                crate::executor::shell_stderr("rmdir: failed to remove '");
                crate::executor::shell_stderr(path);
                crate::executor::shell_stderrln("' (not empty, protected, or not found)");
            }
        }
    }
    Ok(())
}

// ─── rm ───────────────────────────────────────────────────────────────────────

/// `rm [-r] [-f] [-i] <path>...` — remove a file, or (with -r on /data) a directory tree.
pub fn cmd_rm(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut recursive = false;
    let mut force = false;
    let mut interactive = false;
    let mut paths = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            for c in arg.chars().skip(1) {
                match c {
                    'r' | 'R' => recursive = true,
                    'f' => {
                        force = true;
                        interactive = false;
                    }
                    'i' => {
                        interactive = true;
                        force = false;
                    }
                    _ => {}
                }
            }
        } else {
            paths.push(arg);
        }
    }
    if paths.is_empty() {
        if !force {
            crate::executor::shell_stderrln("Usage: rm [-r] [-f] [-i] <path>...");
        }
        return Ok(());
    }

    let pipe = crate::executor::shell_stdin();
    let mut pipe_lines = if !pipe.is_empty() {
        let text = alloc::string::String::from_utf8_lossy(&pipe);
        let lines: Vec<String> = text.lines().map(String::from).collect();
        Some(lines.into_iter())
    } else {
        None
    };

    for path in paths {
        let resolved = resolve_shell_path(path);
        if interactive && !force {
            // The prompt is interaction, not command data: it must be visible before the read
            // blocks, even though the serial dispatcher only flushes its capture afterwards.
            crate::executor::shell_console("rm: remove '");
            crate::executor::shell_console(path);
            crate::executor::shell_console("'? (y/n) ");
            let line = if let Some(iter) = &mut pipe_lines {
                iter.next().unwrap_or_default()
            } else if crate::executor::serial_active() {
                // Serial session: answer arrives as session events (echoed by the shell,
                // Ctrl-C cancels the whole command); legacy fd 0 is never read.
                match crate::executor::terminal_prompt_line() {
                    Ok(crate::executor::PromptLine::Line(line)) => line,
                    Ok(
                        crate::executor::PromptLine::Cancelled | crate::executor::PromptLine::Eof,
                    ) => {
                        return Err(ViError::IO);
                    }
                    Err(_) => {
                        crate::executor::shell_stderrln(
                            "\nrm: input lost; remaining files not removed",
                        );
                        return Err(ViError::IO);
                    }
                }
            } else {
                let mut l = alloc::string::String::new();
                if ostd::io::stdin().read_line(&mut l).is_err() {
                    continue;
                }
                l
            };
            let trimmed = line.trim();
            if !trimmed.eq_ignore_ascii_case("y") && !trimmed.eq_ignore_ascii_case("yes") {
                continue;
            }
        }
        let ok = if recursive && resolved.starts_with("/data/") {
            rm_recursive(&resolved)
        } else {
            vfs_req_ok(&wire::ipc::VfsRequest::Unlink(&resolved))
        };
        if !ok && !force {
            crate::executor::shell_stderr("rm: cannot remove '");
            crate::executor::shell_stderr(path);
            crate::executor::shell_stderrln("'");
        }
    }
    Ok(())
}

// ─── touch ────────────────────────────────────────────────────────────────────

/// `touch <path>...` — create an empty file or update timestamp via VFS IPC.
pub fn cmd_touch(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut any = false;
    for path in args {
        if path.starts_with('-') {
            continue;
        }
        any = true;
        let resolved = resolve_shell_path(path);
        if stat_file_vfs(&resolved).is_none() && !write_file(&resolved, &[]) {
            crate::executor::shell_stderr("touch: cannot touch '");
            crate::executor::shell_stderr(path);
            crate::executor::shell_stderrln("'");
        }
    }
    if !any {
        crate::executor::shell_stderrln("Usage: touch <path>...");
    }
    Ok(())
}

// ─── mv ───────────────────────────────────────────────────────────────────────

fn is_directory_target(resolved: &str) -> bool {
    resolved.ends_with('/')
        || resolved == "/"
        || resolved == "/tmp"
        || resolved == "/data"
        || resolved == "/srv"
        || resolved == "/mnt"
        || resolved == "/mnt/sd"
        || resolved == "/bin"
        || resolved == "/etc"
        || matches!(stat_file_vfs(resolved), Some((_, true)))
}

fn copy_single_file(src: &str, dst: &str) -> bool {
    let Ok(data) = read_file_bytes(src) else {
        return false;
    };
    vfs_write_chunked(dst, &data, false)
}

fn copy_dir_recursive(src: &str, dst: &str) -> bool {
    let _ = vfs_req_ok(&wire::ipc::VfsRequest::Mkdir(dst));
    let entries = match vfs_list_dir_details(src) {
        Some(e) => e,
        None => return false,
    };
    let mut ok = true;
    for (name, is_dir) in entries {
        let child_src = if src == "/" {
            alloc::format!("/{}", name)
        } else {
            alloc::format!("{}/{}", src.trim_end_matches('/'), name)
        };
        let child_dst = if dst == "/" {
            alloc::format!("/{}", name)
        } else {
            alloc::format!("{}/{}", dst.trim_end_matches('/'), name)
        };
        if is_dir {
            ok &= copy_dir_recursive(&child_src, &child_dst);
        } else {
            ok &= copy_single_file(&child_src, &child_dst);
        }
    }
    ok
}

/// `mv <source>... <target>` — rename/move files or directories via VFS IPC (atomic rename).
pub fn cmd_mv(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut paths = Vec::new();
    for arg in args {
        if !arg.starts_with('-') || arg.len() == 1 {
            paths.push(arg);
        }
    }
    if paths.len() < 2 {
        crate::executor::shell_stderrln("Usage: mv <source>... <target>");
        return Ok(());
    }

    let target = paths.pop().unwrap();
    let target_resolved = resolve_shell_path(target);
    let target_is_dir = target.ends_with('/') || is_directory_target(&target_resolved);

    if paths.len() > 1 && !target_is_dir {
        crate::executor::shell_stderr("mv: target '");
        crate::executor::shell_stderr(target);
        crate::executor::shell_stderrln("' is not a directory");
        return Ok(());
    }

    for src in paths {
        let src_resolved = resolve_shell_path(src);
        let final_dst = if target_is_dir {
            let file_name = src_resolved.rsplit('/').next().unwrap_or(&src_resolved);
            if target_resolved == "/" {
                alloc::format!("/{}", file_name)
            } else {
                alloc::format!("{}/{}", target_resolved.trim_end_matches('/'), file_name)
            }
        } else {
            target_resolved.clone()
        };

        // CellosFS volumes rename atomically (a directory with its subtree);
        // elsewhere, or when refused, fall back to copy + delete.
        let same_native =
            |area: &str| src_resolved.starts_with(area) && final_dst.starts_with(area);
        let moved = if same_native("/srv/") || same_native("/data/") {
            vfs_req_ok(&wire::ipc::VfsRequest::Rename {
                old: &src_resolved,
                new: &final_dst,
            })
        } else {
            false
        };

        let ok = if moved {
            true
        } else {
            let is_dir = stat_file_vfs(&src_resolved)
                .map(|(_, d)| d)
                .unwrap_or(false);
            if is_dir {
                if copy_dir_recursive(&src_resolved, &final_dst) {
                    if src_resolved.starts_with("/data/") {
                        rm_recursive(&src_resolved)
                    } else {
                        vfs_req_ok(&wire::ipc::VfsRequest::Rmdir(&src_resolved))
                    }
                } else {
                    false
                }
            } else if copy_single_file(&src_resolved, &final_dst) {
                vfs_req_ok(&wire::ipc::VfsRequest::Unlink(&src_resolved))
            } else {
                false
            }
        };

        if !ok {
            crate::executor::shell_stderr("mv: cannot move '");
            crate::executor::shell_stderr(src);
            crate::executor::shell_stderr("' to '");
            crate::executor::shell_stderr(&final_dst);
            crate::executor::shell_stderrln("'");
        }
    }
    Ok(())
}

// ─── cp ───────────────────────────────────────────────────────────────────────

/// `cp [-r] [-R] <source>... <target>` — copy files or directories via VFS IPC.
pub fn cmd_cp(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut recursive = false;
    let mut paths = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            recursive |= arg.contains('r') || arg.contains('R');
        } else {
            paths.push(arg);
        }
    }
    if paths.len() < 2 {
        crate::executor::shell_stderrln("Usage: cp [-r] <source>... <target>");
        return Ok(());
    }

    let target = paths.pop().unwrap();
    let target_resolved = resolve_shell_path(target);
    let target_is_dir = target.ends_with('/') || is_directory_target(&target_resolved);

    if paths.len() > 1 && !target_is_dir {
        crate::executor::shell_stderr("cp: target '");
        crate::executor::shell_stderr(target);
        crate::executor::shell_stderrln("' is not a directory");
        return Ok(());
    }

    let mut failed = false;
    for src in paths {
        let src_resolved = resolve_shell_path(src);
        let is_dir = stat_file_vfs(&src_resolved)
            .map(|(_, d)| d)
            .unwrap_or(false);

        let final_dst = if target_is_dir {
            let file_name = src_resolved.rsplit('/').next().unwrap_or(&src_resolved);
            if target_resolved == "/" {
                alloc::format!("/{}", file_name)
            } else {
                alloc::format!("{}/{}", target_resolved.trim_end_matches('/'), file_name)
            }
        } else {
            target_resolved.clone()
        };

        if is_dir {
            if !recursive {
                crate::executor::shell_stderr("cp: -r not specified; omitting directory '");
                crate::executor::shell_stderr(src);
                crate::executor::shell_stderrln("'");
                continue;
            }
            if !copy_dir_recursive(&src_resolved, &final_dst) {
                failed = true;
                crate::executor::shell_stderr("cp: failed to copy directory '");
                crate::executor::shell_stderr(src);
                crate::executor::shell_stderrln("'");
            }
        } else {
            if !copy_single_file(&src_resolved, &final_dst) {
                failed = true;
                crate::executor::shell_stderr("cp: cannot copy '");
                crate::executor::shell_stderr(src);
                crate::executor::shell_stderr("' to '");
                crate::executor::shell_stderr(&final_dst);
                crate::executor::shell_stderrln("'");
            }
        }
    }
    if failed {
        Err(ViError::IO)
    } else {
        Ok(())
    }
}

/// Recursively delete a `/data/` directory tree via VFS IPC.
pub fn rm_recursive(path: &str) -> bool {
    vfs_req_ok(&wire::ipc::VfsRequest::RmdirRecursive(path))
}

/// Create one directory (`path` already resolved) via VFS IPC.
pub(crate) fn make_dir(path: &str) -> bool {
    vfs_req_ok(&wire::ipc::VfsRequest::Mkdir(path))
}

/// Remove one file (`path` already resolved) via VFS IPC.
pub(crate) fn unlink(path: &str) -> bool {
    vfs_req_ok(&wire::ipc::VfsRequest::Unlink(path))
}

/// `path` resolved against the shell CWD when relative: the VFS only accepts absolute
/// paths, so every write entry point resolves here (`echo x > f`, `tee f`, `cmd > f`).
fn write_target(path: &str) -> alloc::borrow::Cow<'_, str> {
    if path.starts_with('/') {
        alloc::borrow::Cow::Borrowed(path)
    } else {
        alloc::borrow::Cow::Owned(resolve_shell_path(path))
    }
}

/// Write `content` to `path` (relative to the shell CWD unless absolute) via typed
/// VFS IPC. The VFS server enforces `/data/`/`/tmp/` path authorization.
pub fn write_file(path: &str, content: &[u8]) -> bool {
    let path = write_target(path);
    vfs_req_ok(&wire::ipc::VfsRequest::Write {
        path: &path,
        content,
    })
}

/// Append `content` to `path` (relative to the shell CWD unless absolute) via typed
/// VFS IPC. Caller must chunk if content exceeds the IPC buffer capacity.
pub fn append_file(path: &str, content: &[u8]) -> bool {
    let path = write_target(path);
    vfs_req_ok(&wire::ipc::VfsRequest::Append {
        path: &path,
        content,
    })
}

/// Largest content of one `Write`/`Append` request.
const WRITE_CHUNK_MAX: usize = 3 * 1024;
/// Request framing besides path and content: variant tag and two length varints.
const WRITE_FRAMING: usize = 16;

/// Content bytes one `Write`/`Append` for a `path_len`-byte path carries so the
/// encoded request fits the 4 KiB IPC buffer ([`wire::ipc::IPC_BUF_SIZE`]); 0 when
/// the path alone leaves no room.
fn write_chunk_len(path_len: usize) -> usize {
    wire::ipc::IPC_BUF_SIZE
        .saturating_sub(WRITE_FRAMING + path_len)
        .min(WRITE_CHUNK_MAX)
}

/// Write `data` to `path` in chunks as large as the 4 KiB IPC buffer allows
/// ([`write_chunk_len`]). The first chunk is `Write` (create/truncate), the rest
/// `Append`; with `append` every chunk is `Append`. Stops at the first refused
/// chunk, so a failure can leave a prefix written. A relative `path` is resolved
/// against the shell CWD.
pub fn vfs_write_chunked(path: &str, data: &[u8], append: bool) -> bool {
    let path = write_target(path);
    let path = path.as_ref();
    let chunk = write_chunk_len(path.len());
    if chunk == 0 {
        return false;
    }
    let mut vfs = ostd::clients::VfsClient::new();
    if data.is_empty() {
        return append || vfs.write_file(path, &[]).is_ok();
    }
    data.chunks(chunk).enumerate().all(|(i, piece)| {
        if i == 0 && !append {
            vfs.write_file(path, piece).is_ok()
        } else {
            vfs.append_file(path, piece).is_ok()
        }
    })
}

/// `vwrite <path> <text>` — write text to a VFS path via OP_WRITE (test helper).
pub fn cmd_vwrite(mut args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let path = match args.next() {
        Some(p) => p,
        None => {
            crate::executor::shell_stderrln("Usage: vwrite <path> <text>");
            return Ok(());
        }
    };
    let rest = args.collect::<alloc::vec::Vec<_>>().join(" ");
    if !write_file(path, rest.as_bytes()) {
        crate::executor::shell_stderr("vwrite: failed to write '");
        crate::executor::shell_stderr(path);
        crate::executor::shell_stderrln("'");
    }
    Ok(())
}

/// `vappend <path> <text>` — append text to a VFS path via OP_APPEND (test helper).
pub fn cmd_vappend(mut args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let path = match args.next() {
        Some(p) => p,
        None => {
            crate::executor::shell_stderrln("Usage: vappend <path> <text>");
            return Ok(());
        }
    };
    let rest = args.collect::<alloc::vec::Vec<_>>().join(" ");
    if !append_file(path, rest.as_bytes()) {
        crate::executor::shell_stderr("vappend: failed to append '");
        crate::executor::shell_stderr(path);
        crate::executor::shell_stderrln("'");
    }
    Ok(())
}

fn vfs_read_size(path: &str) -> ViResult<usize> {
    let mut vfs = ostd::clients::VfsClient::new();
    let (size, is_dir) = vfs.stat(path)?;
    if is_dir {
        return Err(ViError::IsADirectory);
    }
    usize::try_from(size).map_err(|_| ViError::InvalidInput)
}

fn read_file_vfs_exact(path: &str, file_len: usize, out: &mut [u8]) -> ViResult<usize> {
    if file_len == 0 {
        return Ok(0);
    }
    if file_len > out.len() {
        return Err(ViError::InvalidArgument);
    }

    let mut vfs = ostd::clients::VfsClient::new();
    let bytes = vfs.read_file_bounded(path, file_len)?;
    if bytes.len() != file_len {
        return Err(ViError::IO);
    }
    out[..file_len].copy_from_slice(&bytes);
    Ok(file_len)
}

/// Read a complete VFS file through caller-owned memory.
///
/// The observed Stat size is a hard bound: short copies, malformed replies,
/// and a destination that cannot hold that snapshot fail rather than truncate.
pub(crate) fn read_file_vfs_result(path: &str, out: &mut [u8]) -> ViResult<usize> {
    let file_len = vfs_read_size(path)?;
    read_file_vfs_exact(path, file_len, out)
}

/// Perform a complete read when the caller already obtained an authorized size.
pub(crate) fn read_file_vfs_known_size(path: &str, size: usize, out: &mut [u8]) -> ViResult<usize> {
    read_file_vfs_exact(path, size, out)
}

/// Allocate a bounded destination and perform a complete read.
pub(crate) fn read_file_vfs_owned(path: &str, max: usize) -> ViResult<Vec<u8>> {
    let file_len = vfs_read_size(path)?;
    if file_len > max {
        return Err(ViError::InvalidArgument);
    }
    let mut vfs = ostd::clients::VfsClient::new();
    let bytes = vfs.read_file_bounded(path, file_len)?;
    if bytes.len() != file_len {
        return Err(ViError::IO);
    }
    Ok(bytes)
}

/// Largest file `cat` reads, as text or as exact bytes.
pub(crate) const CAT_READ_MAX: usize = 1024 * 1024;

/// Read a whole file as exact bytes — no UTF-8 validation or replacement — bounded by
/// [`CAT_READ_MAX`]. VFS files are tried first (stat decides existence, kind and size), then the
/// kernel BootFS. Errors are the reason text shown after `cat: <path>: `; an oversized file
/// fails rather than truncating.
pub(crate) fn read_path_bytes_exact(resolved: &str) -> Result<Vec<u8>, &'static str> {
    if let Some((size, is_dir)) = stat_file_vfs(resolved) {
        if is_dir {
            return Err("Is a directory");
        }
        if size > CAT_READ_MAX {
            return Err("File too large");
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        return read_file_vfs_owned(resolved, CAT_READ_MAX).map_err(|_| "Input/output error");
    }
    if !bootfs_fallback_allowed(resolved) {
        return Err("Permission denied");
    }
    let fd = syscall::sys_open(resolved).map_err(|_| "No such file or directory")?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    let result = loop {
        match syscall::sys_read(fd, &mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                if bytes.len() + n > CAT_READ_MAX {
                    break Err("File too large");
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            Err(_) => break Err("Input/output error"),
        }
    };
    syscall::sys_close(fd);
    result.map(|()| bytes)
}

/// `vcat <path>` — print file content via VFS OP_READ (reads RamFS including /tmp/).
///
/// Unlike `cat`, which reads the kernel-embedded FS, `vcat` reads from the
/// VFS cell's RamFS — the same store that OP_WRITE targets.
pub fn cmd_vcat(mut args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let path = match args.next() {
        Some(p) => p,
        None => {
            crate::executor::shell_stderrln("Usage: vcat <path>");
            return Ok(());
        }
    };
    let mut buf = [0u8; 4096];
    let n = read_file_vfs_result(path, &mut buf).inspect_err(|_| {
        crate::executor::shell_stderr("vcat: cannot read: ");
        crate::executor::shell_stderrln(path);
    })?;
    if let Ok(s) = core::str::from_utf8(&buf[..n]) {
        crate::executor::shell_print(s);
    }
    Ok(())
}

// ─── find ─────────────────────────────────────────────────────────────────────

/// `find <dir> [-name pattern]` — recursively list files under `dir`.
///
/// Uses VFS `ListDir` IPC.  Directories with more than ~30 entries are silently
/// truncated by the 512-byte `ListDir` reply limit — a known v1.0 limitation.
pub fn cmd_find(mut args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let dir = args.next().unwrap_or(".");
    let pattern = if args.next() == Some("-name") {
        args.next()
    } else {
        None
    };
    // Resolve once; pass TID through recursion to avoid a syscall per directory level.
    let vfs_tid = vfs_endpoint();
    find_recursive(dir, pattern, 0, vfs_tid);
    Ok(())
}

/// Maximum directory recursion depth for `find`.  Prevents stack overflow on
/// pathological trees; each level holds ~1 KB of stack for IPC buffers.
const FIND_MAX_DEPTH: usize = 16;

fn find_recursive(dir: &str, pattern: Option<&str>, depth: usize, vfs_tid: usize) {
    if depth >= FIND_MAX_DEPTH {
        return;
    }
    use wire::ipc::{VfsRequest, VfsResponse};
    let mut send = [0u8; 512];
    let mut reply = [0u8; 512];
    if let Ok(VfsResponse::Data(entries)) = ostd::ipc::service_call_typed_bounded::<_, VfsResponse>(
        vfs_tid,
        &VfsRequest::ListDir(dir),
        &mut send,
        &mut reply,
        VFS_LIST_CALL_TICKS,
    ) {
        let text = core::str::from_utf8(entries).unwrap_or("");
        for entry in text.lines() {
            let (kind, name) = if let Some(rest) = entry.strip_prefix("d:") {
                ("d", rest)
            } else if let Some(rest) = entry.strip_prefix("f:") {
                ("f", rest)
            } else {
                continue;
            };
            // Build the full path without heap format for depth-zero dirs.
            let mut full = alloc::string::String::from(dir);
            if !full.ends_with('/') {
                full.push('/');
            }
            full.push_str(name);

            if kind == "f" {
                let matches = pattern.map(|p| name.contains(p)).unwrap_or(true);
                if matches {
                    crate::executor::shell_println(&full);
                }
            } else {
                find_recursive(&full, pattern, depth + 1, vfs_tid);
            }
        }
    }
}

/// List entries with directory metadata from the Userspace VFS Service via IPC.
pub(crate) fn vfs_list_dir_details(
    dir: &str,
) -> Option<alloc::vec::Vec<(alloc::string::String, bool)>> {
    use wire::ipc::{VfsRequest, VfsResponse};
    let vfs_tid = vfs_endpoint();
    let mut send = [0u8; 512];
    let mut reply = [0u8; 512];
    let Ok(VfsResponse::Data(entries)) = ostd::ipc::service_call_typed_bounded::<_, VfsResponse>(
        vfs_tid,
        &VfsRequest::ListDir(dir),
        &mut send,
        &mut reply,
        VFS_LIST_CALL_TICKS,
    ) else {
        return None;
    };
    let text = core::str::from_utf8(entries).ok()?;
    let mut list = alloc::vec::Vec::new();
    for entry in text.lines() {
        if let Some(name) = entry.strip_prefix("d:") {
            list.push((alloc::string::String::from(name), true));
        } else if let Some(name) = entry.strip_prefix("f:") {
            list.push((alloc::string::String::from(name), false));
        }
    }
    Some(list)
}

/// List entries in a directory from the Userspace VFS Service via IPC.
#[allow(dead_code)]
pub(crate) fn vfs_list_dir(dir: &str) -> Option<alloc::vec::Vec<alloc::string::String>> {
    vfs_list_dir_details(dir).map(|entries| entries.into_iter().map(|(name, _)| name).collect())
}
// ─── uniq ─────────────────────────────────────────────────────────────────────

/// Read a `uniq`/`sort` input: a file operand, else the pipe stdin. `Ok(None)` means
/// neither was there and the usage line was printed.
fn filter_input(name: &str, path: &str, usage: &str) -> ViResult<Option<Vec<u8>>> {
    if path.is_empty() {
        let stdin = crate::executor::shell_stdin();
        if stdin.is_empty() {
            crate::executor::shell_println(usage);
            return Ok(None);
        }
        return Ok(Some(stdin));
    }
    read_file_bytes(path).map(Some).map_err(|_| {
        crate::executor::shell_stderrln(&alloc::format!("{}: cannot open '{}'", name, path));
        ViError::NotFound
    })
}

/// Single-letter flags then an optional file: `-c -d` and `-cd` both work. A letter
/// outside `allowed` is `Err` with it; words after the file are ignored.
fn letter_flags<'a>(
    words: impl IntoIterator<Item = &'a str>,
    allowed: &str,
) -> Result<(String, &'a str), char> {
    let mut flags = String::new();
    for word in words {
        match word.strip_prefix('-') {
            Some(letters) if !letters.is_empty() => {
                for c in letters.chars() {
                    if !allowed.contains(c) {
                        return Err(c);
                    }
                    flags.push(c);
                }
            }
            _ => return Ok((flags, word)),
        }
    }
    Ok((flags, ""))
}

/// Report a bad flag of `name` with its usage line; status 1.
fn bad_flag(name: &str, flag: char, usage: &str) -> ViResult<()> {
    crate::executor::shell_stderrln(&alloc::format!(
        "{}: invalid option -- '{}' ({})",
        name,
        flag,
        usage
    ));
    Err(ViError::InvalidInput)
}

/// `uniq` over `lines`: runs of equal adjacent lines collapse to one. `count`
/// prefixes each with its run length (`%7d `), `dups` keeps only runs longer than one,
/// `uniques` only runs of one.
fn uniq_lines(lines: &[&str], count: bool, dups: bool, uniques: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let mut j = i + 1;
        while j < lines.len() && lines[j] == lines[i] {
            j += 1;
        }
        let run = j - i;
        if !(dups && run == 1 || uniques && run > 1) {
            out.push(if count {
                alloc::format!("{:>7} {}", run, lines[i])
            } else {
                String::from(lines[i])
            });
        }
        i = j;
    }
    out
}

const UNIQ_USAGE: &str = "usage: uniq [-c] [-d] [-u] [file]";

/// `uniq [-c] [-d] [-u] [file]` — filter adjacent duplicate lines.
///
/// When called without a file (in a pipeline), reads from `shell_stdin()`.
pub fn cmd_uniq(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let (flags, path) = match letter_flags(args, "cdu") {
        Ok(parsed) => parsed,
        Err(flag) => return bad_flag("uniq", flag, UNIQ_USAGE),
    };
    let Some(data) = filter_input("uniq", path, "Usage: uniq [-c] [-d] [-u] [file]")? else {
        return Ok(());
    };
    let lines = collect_lines(&data);
    for line in uniq_lines(
        &lines,
        flags.contains('c'),
        flags.contains('d'),
        flags.contains('u'),
    ) {
        crate::executor::shell_println(&line);
    }
    Ok(())
}

// ─── sort (stdin-aware) ───────────────────────────────────────────────────────

/// The leading number of `line` for `sort -n`: optional blanks, an optional `-`,
/// digits and one optional fraction; no number sorts as 0, like GNU sort.
fn numeric_key(line: &str) -> f64 {
    let t = line.trim_start();
    let mut end = 0;
    let bytes = t.as_bytes();
    if bytes.first() == Some(&b'-') {
        end = 1;
    }
    let mut seen_dot = false;
    while end < bytes.len() {
        match bytes[end] {
            b'0'..=b'9' => {}
            b'.' if !seen_dot => seen_dot = true,
            _ => break,
        }
        end += 1;
    }
    t[..end].parse().unwrap_or(0.0)
}

/// `sort` over `lines`: byte order, or by leading number with `numeric` (ties in byte
/// order), reversed with `reverse`, then equal neighbours dropped with `unique`.
fn sort_lines(mut lines: Vec<&str>, numeric: bool, reverse: bool, unique: bool) -> Vec<&str> {
    if numeric {
        lines.sort_by(|a, b| {
            numeric_key(a)
                .partial_cmp(&numeric_key(b))
                .unwrap_or(core::cmp::Ordering::Equal)
                .then_with(|| a.cmp(b))
        });
    } else {
        lines.sort_unstable();
    }
    if reverse {
        lines.reverse();
    }
    if unique {
        lines.dedup();
    }
    lines
}

const SORT_USAGE: &str = "usage: sort [-n] [-r] [-u] [file]";

/// `sort [-n] [-r] [-u] [file]` — sort lines (byte order, or numeric with `-n`).
///
/// When called without a file (in a pipeline), reads from `shell_stdin()`.
pub fn cmd_sort(args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let (flags, path) = match letter_flags(args, "nru") {
        Ok(parsed) => parsed,
        Err(flag) => return bad_flag("sort", flag, SORT_USAGE),
    };
    let Some(data) = filter_input("sort", path, "Usage: sort [-n] [-r] [-u] [file]")? else {
        return Ok(());
    };
    let lines = sort_lines(
        collect_lines(&data),
        flags.contains('n'),
        flags.contains('r'),
        flags.contains('u'),
    );
    for line in lines {
        crate::executor::shell_println(line);
    }
    Ok(())
}

// ─── tee ─────────────────────────────────────────────────────────────────────

/// `tee [-a] <path>` — read stdin, write to both stdout sink and a VFS file.
///
/// `-a` appends to the file instead of overwriting. Data flows through the
/// shell pipeline (via `shell_print`) AND is written to `path` via VFS IPC.
pub fn cmd_tee(mut args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut append = false;
    let path = loop {
        match args.next() {
            Some("-a") => append = true,
            Some(p) => break p,
            None => {
                crate::executor::shell_println("Usage: tee [-a] <path>");
                return Ok(());
            }
        }
    };
    let data = crate::executor::shell_stdin();
    if data.is_empty() {
        // No stdin and no pipeline data: nothing to tee.
        return Ok(());
    }
    // Write to the current output sink (console or outer pipeline capture).
    if let Ok(s) = core::str::from_utf8(&data) {
        crate::executor::shell_print(s);
    }
    // Also write the same data to the VFS file.
    if !vfs_write_chunked(path, &data, append) {
        crate::executor::shell_stderr("tee: cannot write '");
        crate::executor::shell_stderr(path);
        crate::executor::shell_stderrln("'");
    }
    Ok(())
}

// ─── awk ─────────────────────────────────────────────────────────────────────

/// `awk [-F sep] [/pattern/] [col,...] [file]` — field extractor and line filter.
///
/// Because the shell tokenizer treats `{` and `}` as syntax operators, the
/// standard `awk '{print $1}'` form cannot be passed intact.  This implementation
/// uses a shell-friendly syntax instead:
///
/// - `-F sep`      — single-character field separator (default: whitespace).
/// - `/pattern/`   — print only lines containing the literal pattern.
/// - `col,...`     — comma-separated 1-based column indices to print (0 = full line;
///   omit to print the entire matching line).
/// - `file`        — path to read; reads `shell_stdin()` when absent.
///
/// Examples:
///   `awk -F: 1`           — first `:` -delimited field on each line
///   `awk /error/ 1 3`     — fields 1 and 3 from lines containing "error"
///   `awk 0`               — passthrough (entire lines)
///   `ps | awk /Running/ 2` — pipe-friendly
pub fn cmd_awk<'a>(mut args: core::str::SplitWhitespace<'a>) -> ViResult<()> {
    let mut sep: Option<char> = None;
    let mut pattern = "";
    let mut cols = [0usize; 8];
    let mut ncols: usize = 0;
    let mut path = "";

    loop {
        match args.next() {
            Some("-F") => match args.next() {
                Some(s) => sep = s.chars().next(),
                None => {
                    crate::executor::shell_println("awk: -F requires a separator character");
                    return Ok(());
                }
            },
            Some(a) if a.starts_with("-F") && a.len() > 2 => {
                sep = a[2..].chars().next();
            }
            // /pattern/ — starts and ends with '/' with no inner '/'
            Some(a)
                if a.len() >= 3
                    && a.starts_with('/')
                    && a.ends_with('/')
                    && !a[1..a.len() - 1].contains('/') =>
            {
                pattern = &a[1..a.len() - 1];
            }
            // col,col,... — non-empty, all digits or commas
            Some(a)
                if !a.is_empty()
                    && a.bytes().all(|b| b.is_ascii_digit() || b == b',')
                    && !a.starts_with(',')
                    && !a.ends_with(',') =>
            {
                for part in a.split(',') {
                    if let Ok(n) = part.parse::<usize>() {
                        if ncols < 8 {
                            cols[ncols] = n;
                            ncols += 1;
                        }
                    }
                }
            }
            Some(a) => {
                path = a;
                break;
            }
            None => break,
        }
    }

    let owned;
    let data: &[u8] = if path.is_empty() {
        owned = crate::executor::shell_stdin();
        if owned.is_empty() {
            crate::executor::shell_println("Usage: awk [-F sep] [/pattern/] [col,...] [file]");
            return Ok(());
        }
        &owned
    } else {
        owned = read_file_bytes(path).map_err(|_| {
            crate::executor::shell_stderr("awk: cannot open '");
            crate::executor::shell_stderr(path);
            crate::executor::shell_stderrln("'");
            ViError::NotFound
        })?;
        &owned
    };

    let text = core::str::from_utf8(data).unwrap_or("");

    for line in text.lines() {
        if !pattern.is_empty() && !line.contains(pattern) {
            continue;
        }

        if ncols == 0 {
            crate::executor::shell_println(line);
        } else {
            let fields: alloc::vec::Vec<&str> = if let Some(s) = sep {
                line.split(s).collect()
            } else {
                line.split_whitespace().collect()
            };
            let mut first_col = true;
            for &col in cols.iter().take(ncols) {
                let val: &str = if col == 0 {
                    line
                } else {
                    fields.get(col - 1).copied().unwrap_or("")
                };
                if !first_col {
                    crate::executor::shell_print(" ");
                }
                crate::executor::shell_print(val);
                first_col = false;
            }
            crate::executor::shell_print("\n");
        }
    }
    Ok(())
}

#[cfg(test)]
mod head_tail_tests {
    use super::*;

    #[test]
    fn counts_come_in_three_spellings_and_the_file_is_optional() {
        assert_eq!(head_tail_args([]), Ok((10, "")));
        assert_eq!(head_tail_args(["-n", "3"]), Ok((3, "")));
        assert_eq!(head_tail_args(["-n3", "f.txt"]), Ok((3, "f.txt")));
        assert_eq!(head_tail_args(["-5", "f.txt"]), Ok((5, "f.txt")));
        assert_eq!(head_tail_args(["f.txt", "-n", "2"]), Ok((10, "f.txt")));
        assert_eq!(head_tail_args(["-n", "x"]), Err("x"));
        assert_eq!(head_tail_args(["-n"]), Err("-n"));
        assert_eq!(head_tail_args(["-l"]), Err("l"));
    }

    #[test]
    fn first_and_last_lines_clamp_to_what_exists() {
        let lines = || collect_lines(b"a\nb\nc\n");
        assert_eq!(first_lines(lines(), 2), ["a", "b"]);
        assert_eq!(last_lines(lines(), 2), ["b", "c"]);
        assert_eq!(first_lines(lines(), 9), ["a", "b", "c"]);
        assert_eq!(last_lines(lines(), 9), ["a", "b", "c"]);
        assert!(last_lines(lines(), 0).is_empty());
    }
}

#[cfg(test)]
mod filter_flag_tests {
    use super::*;

    #[test]
    fn wc_flags_pick_columns_in_fixed_order() {
        let all = WcCols {
            lines: true,
            words: true,
            bytes: true,
        };
        assert_eq!(wc_args([]), Ok((all, "")));
        assert_eq!(wc_args(["f"]), Ok((all, "f")));
        let l = WcCols {
            lines: true,
            words: false,
            bytes: false,
        };
        assert_eq!(wc_args(["-l"]), Ok((l, "")));
        assert_eq!(wc_args(["-l", "f"]), Ok((l, "f")));
        let lc = WcCols {
            lines: true,
            words: false,
            bytes: true,
        };
        assert_eq!(wc_args(["-cl"]), Ok((lc, "")));
        assert_eq!(wc_args(["-x"]), Err('x'));
        assert_eq!(wc_line(b"a b\nc\n", l, ""), "2 \n");
        assert_eq!(wc_line(b"a b\nc\n", all, "f"), "2 3 6 f\n");
        assert_eq!(wc_line(b"a b\nc\n", lc, ""), "2 6 \n");
    }

    #[test]
    fn letter_flags_combine_and_stop_at_the_file() {
        assert_eq!(
            letter_flags(["-nr", "f"], "nru"),
            Ok((String::from("nr"), "f"))
        );
        assert_eq!(
            letter_flags(["-n", "-u"], "nru"),
            Ok((String::from("nu"), ""))
        );
        assert_eq!(letter_flags(["-k"], "nru"), Err('k'));
        assert_eq!(letter_flags(["-"], "nru"), Ok((String::new(), "-")));
    }

    #[test]
    fn sort_numeric_reverse_and_unique() {
        let lines = || alloc::vec!["10", "9", "b", "-2", "9", "1.5x"];
        assert_eq!(
            sort_lines(lines(), false, false, false),
            ["-2", "1.5x", "10", "9", "9", "b"]
        );
        assert_eq!(
            sort_lines(lines(), true, false, false),
            ["-2", "b", "1.5x", "9", "9", "10"]
        );
        assert_eq!(
            sort_lines(lines(), true, true, true),
            ["10", "9", "1.5x", "b", "-2"]
        );
    }

    #[test]
    fn uniq_counts_and_selects_runs() {
        let lines = ["a", "a", "b", "c", "c", "c"];
        assert_eq!(uniq_lines(&lines, false, false, false), ["a", "b", "c"]);
        assert_eq!(
            uniq_lines(&lines, true, false, false),
            ["      2 a", "      1 b", "      3 c"]
        );
        assert_eq!(uniq_lines(&lines, false, true, false), ["a", "c"]);
        assert_eq!(uniq_lines(&lines, false, false, true), ["b"]);
    }
}

#[cfg(test)]
mod write_chunk_tests {
    use super::*;
    use wire::ipc::{encode, VfsRequest, IPC_BUF_SIZE};

    #[test]
    fn a_full_chunk_and_its_path_fit_one_ipc_buffer() {
        let mut buf = [0u8; IPC_BUF_SIZE];
        for path_len in [1, 9, 127, 128, 900, 1000, 2000, 4000] {
            let path = "p".repeat(path_len);
            let chunk = write_chunk_len(path_len);
            let content = vec![0xA5u8; chunk];
            for req in [
                VfsRequest::Write {
                    path: &path,
                    content: &content,
                },
                VfsRequest::Append {
                    path: &path,
                    content: &content,
                },
            ] {
                assert!(
                    encode(&req, &mut buf).is_ok(),
                    "path {path_len}, chunk {chunk}"
                );
            }
        }
        assert_eq!(write_chunk_len(10), WRITE_CHUNK_MAX);
        assert_eq!(write_chunk_len(IPC_BUF_SIZE), 0);
    }
}
