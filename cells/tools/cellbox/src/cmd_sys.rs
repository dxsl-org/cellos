//! System-information shell built-ins: pwd, uname, date, free, env, hostname, whoami,
//! id, nproc, netstat.

use ostd::prelude::*;
use ostd::service::provider_tid;
use ostd::syscall;

pub use crate::cmd_cwd::cmd_pwd;

/// `uname [-a]` — print system identification.
pub fn cmd_uname(mut args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let all = args.any(|a| a == "-a");
    if all {
        crate::executor::shell_println(&alloc::format!(
            "{} {} {} {}",
            ostd::system_info::OS_NAME,
            ostd::system_info::KERNEL_NAME,
            ostd::system_info::KERNEL_VERSION,
            ostd::system_info::ARCH,
        ));
    } else {
        crate::executor::shell_println(ostd::system_info::OS_NAME);
    }
    Ok(())
}

fn frames_to_kib(frames: u64, page_size: u64) -> Option<u64> {
    frames.checked_mul(page_size).map(|bytes| bytes / 1024)
}
fn validated_kib(
    total_frames: u64,
    used_frames: u64,
    free_frames: u64,
    page_size: u64,
) -> Option<(u64, u64, u64)> {
    if used_frames.checked_add(free_frames) != Some(total_frames) || page_size == 0 {
        return None;
    }
    Some((
        frames_to_kib(total_frames, page_size)?,
        frames_to_kib(used_frames, page_size)?,
        frames_to_kib(free_frames, page_size)?,
    ))
}

fn decimal(mut value: u64, buffer: &mut [u8; 20]) -> &str {
    let mut cursor = buffer.len();
    loop {
        cursor -= 1;
        buffer[cursor] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    core::str::from_utf8(&buffer[cursor..]).expect("decimal digits are valid UTF-8")
}

/// `free` — print one physical-frame allocator snapshot in KiB.
pub fn cmd_free(_args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let info = syscall::sys_mem_info().map_err(|_| {
        crate::executor::shell_println("free: MemInfo denied or unavailable");
        ViError::Unknown
    })?;
    let Some((total_kib, used_kib, free_kib)) = validated_kib(
        info.total_frames,
        info.used_frames,
        info.free_frames,
        info.page_size,
    ) else {
        crate::executor::shell_println("free: MemInfo denied or unavailable");
        return Err(ViError::Unknown);
    };

    let mut total_buf = [0u8; 20];
    let mut used_buf = [0u8; 20];
    let mut free_buf = [0u8; 20];
    let total = decimal(total_kib, &mut total_buf);
    let used = decimal(used_kib, &mut used_buf);
    let free = decimal(free_kib, &mut free_buf);

    crate::executor::shell_println("              total        used        free");
    crate::executor::shell_print("Mem (KiB):    ");
    crate::executor::shell_print(total);
    crate::executor::shell_print("      ");
    crate::executor::shell_print(used);
    crate::executor::shell_print("      ");
    crate::executor::shell_println(free);
    Ok(())
}

/// `env` — the effective `PATH`, `SHELL`, `OS`, then the exported variables (P2.6):
/// what a launched program gets in its environment, plus the search order.
pub fn cmd_env(_args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let path_var = crate::shell_state::get_var("PATH");
    crate::executor::shell_print("PATH=");
    crate::executor::shell_println(&crate::pkg::effective_path(path_var.as_deref()));
    crate::executor::shell_println("SHELL=/bin/cellbox");
    crate::executor::shell_println("OS=Cellos");
    for (name, value) in crate::shell_state::exported_variables() {
        crate::executor::shell_println(&alloc::format!("{name}={value}"));
    }
    Ok(())
}

/// `uptime` — print time since boot in seconds.
///
/// Reads the kernel monotonic timer; converts ticks to seconds at 10 MHz.
pub fn cmd_uptime(_args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let ticks = syscall::sys_get_time();
    let secs = ticks / 10_000_000; // 10 MHz mtime
    crate::executor::shell_print(&alloc::format!("up {} seconds\n", secs));
    Ok(())
}

/// `shutdown` — refused. Raw syscall 502 is permitted by the kernel only for the retained
/// `/bin/shutdown` worker, so the shell's own attempt is denied (logged by the kernel as
/// `raw opcode 502 denied for cellbox`) and returns here; the shell stays alive.
pub fn cmd_shutdown() -> i32 {
    syscall::sys_shutdown_denied();
    crate::executor::shell_stderrln("shutdown: use /bin/shutdown");
    crate::commands::REFUSED_STATUS
}

/// `sleep <seconds>` — pause execution for the given number of whole seconds.
///
/// Real seconds on the monotonic clock on every architecture, parked in one-tick
/// `SetTimer` steps (`top::wait_until`), so the shell is off the run queue while it waits.
/// Ctrl-C on the session ends the wait with `^C` and status 130 (S10-3b); without a
/// session (a one-shot) the kernel's operation cancel is the only stop.
pub fn cmd_sleep(args: &[String]) -> i32 {
    let Some(delay_ns) = args.first().and_then(|operand| sleep_delay_ns(operand)) else {
        crate::executor::shell_stderrln("Usage: sleep <seconds>");
        return 0;
    };
    let latch = crate::executor::job_latch();
    sleep_status(crate::top::wait_until(delay_ns, &mut || latch.poll_now()))
}

/// Status of a finished `sleep`: 0 when the time elapsed, `^C` and 130 when interrupted.
fn sleep_status(waited: crate::top::Waited) -> i32 {
    match waited {
        crate::top::Waited::Elapsed => 0,
        crate::top::Waited::Interrupted => {
            crate::executor::shell_console("^C\n");
            crate::typed::INTERRUPTED_STATUS
        }
    }
}

/// Nanoseconds requested by a `sleep` operand of ASCII digits (whole seconds,
/// saturating); `None` for any other operand.
fn sleep_delay_ns(operand: &str) -> Option<u64> {
    let mut secs = 0u64;
    for ch in operand.bytes() {
        if !ch.is_ascii_digit() {
            return None;
        }
        secs = secs.saturating_mul(10).saturating_add((ch - b'0') as u64);
    }
    Some(secs.saturating_mul(1_000_000_000))
}

// ─── identity: hostname, whoami, id, nproc ────────────────────────────────────

/// The machine name: fixed, there is no network naming service (the prompt's `\h`).
pub const HOSTNAME: &str = "cellos";
/// The session user while `USER` is unset (the prompt's `\u`).
pub const DEFAULT_USER: &str = "dev";
/// The numeric id `id` reports. Cellos has no POSIX user database; scripts that
/// parse `id -u` get one stable non-root number.
pub const SESSION_ID: u32 = 1000;

/// The session user: `USER` when set and non-empty, else [`DEFAULT_USER`].
pub fn session_user() -> alloc::string::String {
    crate::shell_state::get_var("USER")
        .filter(|user| !user.is_empty())
        .unwrap_or_else(|| alloc::string::String::from(DEFAULT_USER))
}

/// `id [-u|-g|-G] [-n]` output for `user`; `None` for an unknown option.
pub fn id_line(user: &str, args: &[alloc::string::String]) -> Option<alloc::string::String> {
    let (mut field, mut names) = (false, false);
    for arg in args {
        match arg.as_str() {
            "-u" | "-g" | "-G" => field = true,
            "-n" => names = true,
            _ => return None,
        }
    }
    Some(match (field, names) {
        (true, true) => alloc::string::String::from(user),
        (true, false) => alloc::format!("{SESSION_ID}"),
        (false, _) => alloc::format!(
            "uid={SESSION_ID}({user}) gid={SESSION_ID}({user}) groups={SESSION_ID}({user})"
        ),
    })
}

pub fn cmd_hostname(args: &[alloc::string::String]) -> i32 {
    if !args.is_empty() {
        crate::executor::shell_stderrln("hostname: the host name is fixed");
        return 1;
    }
    crate::executor::shell_println(HOSTNAME);
    0
}

pub fn cmd_whoami(args: &[alloc::string::String]) -> i32 {
    if !args.is_empty() {
        crate::executor::shell_stderrln("Usage: whoami");
        return 2;
    }
    crate::executor::shell_println(&session_user());
    0
}

pub fn cmd_id(args: &[alloc::string::String]) -> i32 {
    match id_line(&session_user(), args) {
        Some(line) => {
            crate::executor::shell_println(&line);
            0
        }
        None => {
            crate::executor::shell_stderrln("Usage: id [-u|-g|-G] [-n]");
            2
        }
    }
}

pub fn cmd_nproc(args: &[alloc::string::String]) -> i32 {
    if args.iter().any(|a| a != "--all") {
        crate::executor::shell_stderrln("Usage: nproc [--all]");
        return 2;
    }
    crate::executor::shell_println(&alloc::format!("{}", syscall::sys_get_cpu_count().max(1)));
    0
}

/// `blktest` — attempt a raw block read from the shell cell (a non-VFS cell).
///
/// Prints `"blkio: denied"` when Phase G's capability gate correctly rejects the
/// call, or `"blkio: ALLOWED (BUG)"` if the gate is missing. Used exclusively
/// by the `block_io_denied_non_vfs` integration test.
pub fn cmd_blkio_test(_args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let mut buf = [0u8; 512];
    if syscall::sys_blk_read(0, &mut buf) {
        crate::executor::shell_println("blkio: ALLOWED (BUG)");
    } else {
        crate::executor::shell_println("blkio: denied");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        id_line, netstat_filter, netstat_rows, sleep_delay_ns, sleep_status, validated_kib,
    };
    use alloc::string::String;

    fn args(list: &[&str]) -> alloc::vec::Vec<String> {
        list.iter().map(|s| String::from(*s)).collect()
    }

    fn names() -> [(u64, String); 1] {
        [(7, String::from("sshd"))]
    }

    fn sockets() -> [wire::net_list::Record; 3] {
        use wire::net_list::{Record, FLAG_OWN, PROTO_TCP, PROTO_UDP, STATE_UDP};
        [
            Record {
                proto: PROTO_TCP,
                state: 0x0A,
                local_port: 22,
                owner_cell: 7,
                ..Record::default()
            },
            Record {
                proto: PROTO_TCP,
                state: 0x03,
                flags: FLAG_OWN,
                local_addr: [10, 0, 2, 15],
                local_port: 49152,
                remote_addr: [10, 0, 2, 2],
                remote_port: 80,
                recv_queue: 12,
                owner_cell: 9,
                ..Record::default()
            },
            Record {
                proto: PROTO_UDP,
                state: STATE_UDP,
                flags: FLAG_OWN,
                local_port: 5353,
                ..Record::default()
            },
        ]
    }

    #[test]
    fn netstat_lists_listeners_and_connections_with_the_owner() {
        let rows = netstat_rows(&sockets(), netstat_filter(&[]).expect("no flags"), &names());
        assert_eq!(rows.len(), 4);
        assert!(
            rows[0].starts_with("Proto Recv-Q Send-Q Local Address") && rows[0].ends_with("Cell")
        );
        assert!(rows[1].starts_with("tcp ") && rows[1].contains("0.0.0.0:22 "));
        assert!(rows[1].contains("0.0.0.0:* ") && rows[1].contains("LISTEN"));
        assert!(
            rows[1].ends_with(" 7/sshd"),
            "a named Cell's listener: {}",
            rows[1]
        );
        assert!(rows[2].contains("10.0.2.15:49152") && rows[2].contains("10.0.2.2:80 "));
        assert!(
            rows[2].contains("ESTABLISHED") && rows[2].ends_with(" 9"),
            "unnamed: {}",
            rows[2]
        );
        assert!(rows[2].contains("    12 "), "Recv-Q: {}", rows[2]);
        assert!(rows[3].starts_with("udp ") && rows[3].contains("0.0.0.0:5353"));
        assert!(rows[3].ends_with(" -"), "no owner: {}", rows[3]);
    }

    #[test]
    fn netstat_flags_filter_like_linux() {
        let pick = |flags: &[&str]| {
            let filter = netstat_filter(&args(flags)).expect("flags");
            netstat_rows(&sockets(), filter, &[]).len() - 1
        };
        assert_eq!(pick(&["-tlnp"]), 1, "tcp listeners only");
        assert_eq!(pick(&["-t"]), 2);
        assert_eq!(pick(&["-u", "-a"]), 1);
        assert_eq!(
            pick(&["-l"]),
            2,
            "tcp listener and the unconnected udp socket"
        );
        assert_eq!(pick(&["-tu", "-n"]), 3);
        for bad in [&["-x"][..], &["--all"], &["-"], &["eth0"]] {
            assert_eq!(netstat_filter(&args(bad)), None, "{bad:?}");
        }
    }

    #[test]
    fn id_prints_the_fixed_session_ids() {
        let s = |w: &[&str]| {
            w.iter()
                .map(|x| String::from(*x))
                .collect::<alloc::vec::Vec<_>>()
        };
        assert_eq!(
            id_line("dev", &[]).as_deref(),
            Some("uid=1000(dev) gid=1000(dev) groups=1000(dev)")
        );
        assert_eq!(id_line("ann", &s(&["-u"])).as_deref(), Some("1000"));
        assert_eq!(id_line("ann", &s(&["-un"])), None);
        assert_eq!(id_line("ann", &s(&["-u", "-n"])).as_deref(), Some("ann"));
        assert_eq!(id_line("ann", &s(&["-x"])), None);
    }

    #[test]
    fn sleep_returns_130_when_interrupted_and_0_when_elapsed() {
        assert_eq!(sleep_status(crate::top::Waited::Elapsed), 0);
        assert_eq!(sleep_status(crate::top::Waited::Interrupted), 130);
    }

    #[test]
    fn valid_frame_snapshot_survives_independent_kib_flooring() {
        assert_eq!(validated_kib(2, 1, 1, 1536), Some((3, 1, 1)));
    }

    #[test]
    fn invalid_zero_sized_or_overflowing_frame_snapshot_is_rejected() {
        assert_eq!(validated_kib(3, 1, 1, 4096), None);
        assert_eq!(validated_kib(2, 1, 1, 0), None);
        assert_eq!(validated_kib(u64::MAX, u64::MAX, 1, 1), None);
        assert_eq!(validated_kib(u64::MAX, u64::MAX, 0, 2), None);
    }

    #[test]
    fn sleep_operand_is_whole_real_seconds_in_nanoseconds() {
        // One second is 1e9 monotonic ns on every architecture (it was 10 ms of
        // raw x86 HPET ticks), so the shell is parked for the full second.
        assert_eq!(sleep_delay_ns("1"), Some(1_000_000_000));
        assert_eq!(sleep_delay_ns("0"), Some(0));
        assert_eq!(sleep_delay_ns("12"), Some(12_000_000_000));
        assert_eq!(sleep_delay_ns("99999999999999999999"), Some(u64::MAX));
    }

    #[test]
    fn sleep_operand_other_than_digits_is_refused() {
        assert_eq!(sleep_delay_ns("1.5"), None);
        assert_eq!(sleep_delay_ns("-1"), None);
        assert_eq!(sleep_delay_ns("1s"), None);
    }
}

/// 5 s: one net-service request; `GetLocalIp` is answered once, from memory.
const NET_CALL_TICKS: u64 = 500;

/// `ifconfig` / `ip` — query and print the network interface IP address from service-net.
pub fn cmd_ifconfig(_args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    use wire::ipc::{NetRequest, NetResponse};

    let Some(net_tid) = provider_tid(abi::syscall::service::NET) else {
        crate::executor::shell_println("ifconfig: network service (/bin/net) is not running");
        return Ok(());
    };

    let mut send = [0u8; 512];
    let mut reply = [0u8; 512];
    let Ok(NetResponse::Addr(ip)) = ostd::ipc::service_call_typed_bounded::<_, NetResponse>(
        net_tid,
        &NetRequest::GetLocalIp,
        &mut send,
        &mut reply,
        NET_CALL_TICKS,
    ) else {
        crate::executor::shell_println("ifconfig: no response from network service");
        return Ok(());
    };
    if ip == [0, 0, 0, 0] {
        crate::executor::shell_println("eth0: link up, waiting for address assignment...");
    } else if ip[0] == 169 && ip[1] == 254 {
        crate::executor::shell_println(&alloc::format!(
            "eth0: inet {}.{}.{}.{}  netmask 255.255.0.0  (Link-Local RFC 3927)",
            ip[0],
            ip[1],
            ip[2],
            ip[3]
        ));
    } else {
        crate::executor::shell_println(&alloc::format!(
            "eth0: inet {}.{}.{}.{}  netmask 255.255.255.0  (DHCP)",
            ip[0],
            ip[1],
            ip[2],
            ip[3]
        ));
    }
    Ok(())
}

// ─── netstat / ss ──────────────────────────────────────────────────────────────────────────

/// What `netstat` prints: protocols and whether listeners, connections or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NetstatFilter {
    tcp: bool,
    udp: bool,
    listening: bool,
    connected: bool,
}

const NETSTAT_USAGE: &str = "Usage: netstat [-tulanp]  (ss takes the same flags)";

/// Linux flag letters: `-t`/`-u` pick protocols (both by default), `-l` only
/// listeners, `-a` listeners and connections (the default here, since a dev
/// shell mostly asks "what is listening"), `-n`/`-p` accepted: addresses are
/// always numeric and the owner column is always shown.
pub(crate) fn netstat_filter(args: &[alloc::string::String]) -> Option<NetstatFilter> {
    let (mut tcp, mut udp, mut listen_only) = (false, false, false);
    for arg in args {
        let letters = arg
            .strip_prefix('-')
            .filter(|l| !l.is_empty() && !l.starts_with('-'))?;
        for letter in letters.chars() {
            match letter {
                't' => tcp = true,
                'u' => udp = true,
                'l' => listen_only = true,
                'a' | 'n' | 'p' => {}
                _ => return None,
            }
        }
    }
    let any = !tcp && !udp;
    Some(NetstatFilter {
        tcp: tcp || any,
        udp: udp || any,
        listening: true,
        connected: !listen_only,
    })
}

fn tcp_state_name(state: u8) -> &'static str {
    match state {
        0x00 => "CLOSED",
        0x01 => "SYN_SENT",
        0x02 => "SYN_RECV",
        0x03 => "ESTABLISHED",
        0x04 => "FIN_WAIT1",
        0x05 => "FIN_WAIT2",
        0x06 => "CLOSE_WAIT",
        0x07 => "CLOSING",
        0x08 => "LAST_ACK",
        0x09 => "TIME_WAIT",
        0x0A => "LISTEN",
        _ => "?",
    }
}

fn netstat_endpoint(addr: [u8; 4], port: u16) -> alloc::string::String {
    let host = if addr == [0; 4] {
        alloc::string::String::from("0.0.0.0")
    } else {
        alloc::format!("{}.{}.{}.{}", addr[0], addr[1], addr[2], addr[3])
    };
    if port == 0 {
        alloc::format!("{host}:*")
    } else {
        alloc::format!("{host}:{port}")
    }
}

/// The rows `filter` keeps, header first. `Cell` is `id/name` of the owning
/// Cell (`names` from telemetry), `id` alone when the Cell is gone or unnamed,
/// `-` for a socket with no recorded owner.
pub(crate) fn netstat_rows(
    records: &[wire::net_list::Record],
    filter: NetstatFilter,
    names: &[(u64, alloc::string::String)],
) -> Vec<alloc::string::String> {
    use wire::net_list::{PROTO_TCP, PROTO_UDP};
    let mut rows = alloc::vec![alloc::format!(
        "{:<5} {:>6} {:>6} {:<21} {:<21} {:<11} {}",
        "Proto",
        "Recv-Q",
        "Send-Q",
        "Local Address",
        "Foreign Address",
        "State",
        "Cell"
    )];
    for r in records {
        let (proto, state, listening) = match r.proto {
            PROTO_TCP => ("tcp", tcp_state_name(r.state), r.state == 0x0A),
            // An unconnected UDP socket is the closest thing to a listener.
            PROTO_UDP => ("udp", "", true),
            _ => continue,
        };
        let wanted_proto = if r.proto == PROTO_TCP {
            filter.tcp
        } else {
            filter.udp
        };
        let wanted_kind = if listening {
            filter.listening
        } else {
            filter.connected
        };
        if !wanted_proto || !wanted_kind {
            continue;
        }
        rows.push(alloc::format!(
            "{:<5} {:>6} {:>6} {:<21} {:<21} {:<11} {}",
            proto,
            r.recv_queue,
            r.send_queue,
            netstat_endpoint(r.local_addr, r.local_port),
            netstat_endpoint(r.remote_addr, r.remote_port),
            state,
            netstat_cell(r.owner_cell, names)
        ));
    }
    rows
}

/// The `Cell` column: `id/name`, `id` without a name, `-` without an owner.
fn netstat_cell(cell_id: u64, names: &[(u64, alloc::string::String)]) -> alloc::string::String {
    if cell_id == 0 {
        return alloc::string::String::from("-");
    }
    match names.iter().find(|(id, _)| *id == cell_id) {
        Some((_, name)) if !name.is_empty() => alloc::format!("{cell_id}/{name}"),
        _ => alloc::format!("{cell_id}"),
    }
}

/// Live Cell names by id from one telemetry capture (the `ps`/`top` source);
/// empty when telemetry is unavailable, which leaves bare ids in the column.
fn netstat_cell_names() -> Vec<(u64, alloc::string::String)> {
    use crate::text_engine::top::sample::{Rows, Sampler};
    use crate::text_engine::top::View;
    let view = View::Cells;
    match crate::top::TelemetryReader::new(view).capture(&mut Sampler::new(), view) {
        Ok(frame) => match frame.rows {
            Rows::Cells(cells) => cells.into_iter().map(|c| (c.cell_id, c.name)).collect(),
            Rows::Tasks(_) => Vec::new(),
        },
        Err(_) => Vec::new(),
    }
}

/// Pages a listing may take: the service holds at most 290 capped sockets.
const NETSTAT_MAX_PAGES: usize = 8;

/// `netstat` / `ss` — list sockets from service-net (`wire::net_list`).
/// The service decides what is visible: this Cell's sockets and every
/// listener, every Cell's sockets on a dev image.
pub fn cmd_netstat(args: &[alloc::string::String]) -> i32 {
    let Some(filter) = netstat_filter(args) else {
        crate::executor::shell_stderrln(NETSTAT_USAGE);
        return 2;
    };
    let Some(net_tid) = provider_tid(abi::syscall::service::NET) else {
        crate::executor::shell_stderrln("netstat: network service (/bin/net) is not running");
        return 1;
    };
    let mut records = Vec::new();
    let mut after = 0u32;
    for _ in 0..NETSTAT_MAX_PAGES {
        let mut reply = [0u8; wire::ipc::IPC_BUF_SIZE];
        let request = wire::net_list::encode_request(after);
        let page = match ostd::ipc::call_bytes(net_tid, &request, &mut reply, NET_CALL_TICKS)
            .map(wire::ipc::decode::<wire::ipc::NetResponse<'_>>)
        {
            Ok(Ok(wire::ipc::NetResponse::Data(page))) => page,
            other => {
                crate::executor::shell_stderrln(&alloc::format!(
                    "netstat: the network service does not list sockets ({})",
                    match other {
                        Err(error) => alloc::format!("{error:?}"),
                        Ok(Err(_)) => alloc::string::String::from("undecodable reply"),
                        Ok(Ok(response)) => alloc::format!("{response:?}"),
                    }
                ));
                return 1;
            }
        };
        let Some((next, page_records)) = wire::net_list::decode_page(page) else {
            crate::executor::shell_stderrln("netstat: malformed reply from the network service");
            return 1;
        };
        records.extend(page_records);
        if next == 0 || next <= after {
            break;
        }
        after = next;
    }
    for row in netstat_rows(&records, filter, &netstat_cell_names()) {
        crate::executor::shell_println(&row);
    }
    0
}

// ─── date ─────────────────────────────────────────────────────────────────────

/// Convert Unix epoch seconds to calendar fields (UTC, proleptic Gregorian).
fn epoch_to_datetime(mut secs: u64) -> (u64, u8, u8, u8, u8, u8) {
    fn is_leap(y: u64) -> bool {
        (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
    }
    fn days_in_month(m: u8, y: u64) -> u64 {
        match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if is_leap(y) => 29,
            2 => 28,
            _ => 30,
        }
    }
    let mut year = 1970u64;
    loop {
        let days = if is_leap(year) { 366 } else { 365 };
        if secs < days * 86400 {
            break;
        }
        secs -= days * 86400;
        year += 1;
    }
    let mut month = 1u8;
    loop {
        let d = days_in_month(month, year) * 86400;
        if secs < d {
            break;
        }
        secs -= d;
        month += 1;
    }
    let day = (secs / 86400 + 1) as u8;
    secs %= 86400;
    let hour = (secs / 3600) as u8;
    secs %= 3600;
    let min = (secs / 60) as u8;
    let sec = (secs % 60) as u8;
    (year, month, day, hour, min, sec)
}

fn pad2(buf: &mut [u8; 2], n: u8) -> &str {
    buf[0] = b'0' + n / 10;
    buf[1] = b'0' + n % 10;
    core::str::from_utf8(buf).unwrap_or("??")
}

/// `date` — print the current UTC date and time from the hardware RTC.
///
/// Falls back to the monotonic timer if no RTC is present (epoch = 0).
pub fn cmd_date(_args: crate::text_engine::args::LegacyArgs<'_>) -> ViResult<()> {
    let epoch_secs = ostd::syscall::sys_get_wall_secs();
    if epoch_secs == 0 {
        // No RTC available — show uptime instead
        let ticks = syscall::sys_get_time();
        let secs = ticks / 10_000_000;
        crate::executor::shell_println(&alloc::format!("date: no RTC — uptime {} seconds", secs));
        return Ok(());
    }

    let month_names = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let (year, month, day, hour, min, sec) = epoch_to_datetime(epoch_secs);
    let month_name = month_names
        .get((month as usize).saturating_sub(1))
        .copied()
        .unwrap_or("???");

    let mut h2 = [0u8; 2];
    let mut m2 = [0u8; 2];
    let mut s2 = [0u8; 2];
    let mut d2 = [0u8; 2];

    // Output: "Sep 03 14:35:22 UTC 2026"
    let out = alloc::format!(
        "{} {} {}:{}:{} UTC {}",
        month_name,
        pad2(&mut d2, day),
        pad2(&mut h2, hour),
        pad2(&mut m2, min),
        pad2(&mut s2, sec),
        year,
    );
    crate::executor::shell_println(&out);
    Ok(())
}
