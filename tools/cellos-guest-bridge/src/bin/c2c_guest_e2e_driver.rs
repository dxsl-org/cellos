// SPDX-License-Identifier: Apache-2.0
//! Tier-3 Linux guest E2E verifier for:
//! 1. Raw hostile-root `/dev/hvcN` `Spec 25 AC-24` negative controls (1..=6, including
//!    undrained `receiveq` flood > 16 requests without hanging guest vCPU/timer).
//! 2. Full Varlink (`JSON + 0x00`) client verification over `/run/cellos/c2c.sock`
//!    (`GetInfo`, `GetInterfaceDescription`, `Ping`, `Echo`, `Notify` oneway,
//!    `StreamSeq` credit-paced `more`, and 64 KiB `BulkRead` `upgrade` + `SHUT_WR`).

#![deny(unsafe_code)]

#[cfg(not(target_os = "linux"))]
compile_error!("c2c-guest-e2e-driver targets Linux Tier-3 guests only");

#[allow(dead_code)]
#[path = "../sysfs_port.rs"]
mod sysfs_port;

use std::env;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use wire::c2c_diag::{self, DiagError, Ping, PingIn, PingOut};
use wire::c2c_guest_bridge::{C2cbFrame, C2cbKind, C2cbStreamDecoder};
use wire::c2c_schema::{encode_framed_request, C2cWireReply, EXPORT_ID_STREAM_PULL};
use wire::c2c_upgrade::crc32;
use wire::ipc::decode as ipc_decode;

fn read_next_c2cb(
    tty: &mut fs::File,
    dec: &mut C2cbStreamDecoder,
    timeout: Duration,
) -> Result<C2cbFrame, String> {
    let deadline = Instant::now() + timeout;
    let mut scratch = [0u8; 4096];
    loop {
        match dec.pop_frame() {
            Ok(Some(f)) => return Ok(f),
            Ok(None) => {}
            Err(e) => return Err(format!("decoder error: {e:?}")),
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for C2CB frame on /dev/hvc*".to_string());
        }
        match tty.read(&mut scratch) {
            Ok(0) => thread::sleep(Duration::from_millis(2)),
            Ok(n) => dec
                .push_bytes(&scratch[..n])
                .map_err(|e| format!("push_bytes error: {e:?}"))?,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("tty read error: {e}")),
        }
    }
}

fn write_all_nonblocking(
    tty: &mut fs::File,
    mut data: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while !data.is_empty() {
        if Instant::now() >= deadline {
            return Err("timed out writing to /dev/hvc*".to_string());
        }
        match tty.write(data) {
            Ok(0) => thread::sleep(Duration::from_millis(1)),
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("tty write error: {e}")),
        }
    }
    Ok(())
}

fn make_ping_payload(nonce: u64, digest8: u64) -> Vec<u8> {
    let mut buf = [0u8; 64];
    let len = encode_framed_request(Ping::EXPORT_ID, digest8, 0, &PingIn { nonce }, &mut buf)
        .expect("encode ping");
    buf[..len].to_vec()
}

fn run_raw_ac24_controls(dev_override: Option<PathBuf>) -> Result<(), String> {
    let dev_path = match dev_override {
        Some(p) => p,
        None => sysfs_port::discover_slot7_hvc_in(
            Path::new("/sys/class/tty"),
            Some(Path::new("/proc/iomem")),
            Path::new("/dev"),
        )?,
    };
    println!("AC24_SLOT7_DEVICE={}", dev_path.display());

    let mut tty = sysfs_port::open_raw_nonblocking_tty(&dev_path)
        .map_err(|e| format!("open_raw_nonblocking_tty '{}': {e}", dev_path.display()))?;
    let mut dec = C2cbStreamDecoder::new();
    let tmo = Duration::from_secs(10);

    // 1. System services VFS=1 and KMS=13 MUST be hard-denied!
    for (idx, sys_sid) in [(101u64, 1u16), (102u64, 13u16)] {
        let f = C2cbFrame::new(
            C2cbKind::Call,
            0,
            idx,
            sys_sid,
            1,
            0,
            2_000,
            make_ping_payload(idx, c2c_diag::SCHEMA_DIGEST8),
        )
        .unwrap();
        write_all_nonblocking(&mut tty, &f.encode().unwrap(), tmo)?;
        let rep = read_next_c2cb(&mut tty, &mut dec, tmo)?;
        if rep.header.request_id != idx || rep.header.kind != C2cbKind::ReplyRefused {
            return Err(format!(
                "expected ReplyRefused for sys_sid={sys_sid}, got {rep:?}"
            ));
        }
    }
    println!("AC24_NEG1_SYSTEM_SERVICES_DENIED=PASS");

    // 2. Unlisted / non-guest-exportable method (`HostOnlyProbe`, export_id = 6) MUST be denied!
    let mut probe_buf = [0u8; 64];
    let plen =
        encode_framed_request(6, c2c_diag::SCHEMA_DIGEST8, 0, &99u32, &mut probe_buf).unwrap();
    let f_unlisted = C2cbFrame::new(
        C2cbKind::Call,
        0,
        201,
        c2c_diag::SERVICE_ID,
        6,
        0,
        2_000,
        probe_buf[..plen].to_vec(),
    )
    .unwrap();
    write_all_nonblocking(&mut tty, &f_unlisted.encode().unwrap(), tmo)?;
    let rep_unlisted = read_next_c2cb(&mut tty, &mut dec, tmo)?;
    if rep_unlisted.header.request_id != 201 || rep_unlisted.header.kind != C2cbKind::ReplyRefused {
        return Err(format!(
            "expected ReplyRefused for HostOnlyProbe, got {rep_unlisted:?}"
        ));
    }
    println!("AC24_NEG2_UNLISTED_EXPORT_DENIED=PASS");

    // 3. Forged `StreamPull` ID MUST be denied!
    let f_forged = C2cbFrame::new(
        C2cbKind::StreamPull,
        0,
        0xDEAD_BEEF,
        c2c_diag::SERVICE_ID,
        EXPORT_ID_STREAM_PULL,
        4,
        2_000,
        Vec::new(),
    )
    .unwrap();
    write_all_nonblocking(&mut tty, &f_forged.encode().unwrap(), tmo)?;
    let rep_forged = read_next_c2cb(&mut tty, &mut dec, tmo)?;
    if rep_forged.header.request_id != 0xDEAD_BEEF
        || rep_forged.header.kind != C2cbKind::ReplyRefused
    {
        return Err(format!(
            "expected ReplyRefused for forged StreamPull, got {rep_forged:?}"
        ));
    }
    println!("AC24_NEG3_FORGED_STREAM_ID_DENIED=PASS");

    // 4. Mismatched `schema_digest8` MUST be denied!
    let f_baddig = C2cbFrame::new(
        C2cbKind::Call,
        0,
        401,
        c2c_diag::SERVICE_ID,
        Ping::EXPORT_ID,
        0,
        2_000,
        make_ping_payload(401, c2c_diag::SCHEMA_DIGEST8 ^ 1),
    )
    .unwrap();
    write_all_nonblocking(&mut tty, &f_baddig.encode().unwrap(), tmo)?;
    let rep_baddig = read_next_c2cb(&mut tty, &mut dec, tmo)?;
    if rep_baddig.header.request_id != 401 || rep_baddig.header.kind != C2cbKind::ReplyRefused {
        return Err(format!(
            "expected ReplyRefused for bad schema_digest8, got {rep_baddig:?}"
        ));
    }
    println!("AC24_NEG4_DIGEST_MISMATCH_DENIED=PASS");

    // 5. Corrupted CRC32 frame MUST be dropped and subsequent valid Ping MUST succeed!
    let mut bad_crc_wire = C2cbFrame::new(
        C2cbKind::Call,
        0,
        501,
        c2c_diag::SERVICE_ID,
        Ping::EXPORT_ID,
        0,
        2_000,
        make_ping_payload(501, c2c_diag::SCHEMA_DIGEST8),
    )
    .unwrap()
    .encode()
    .unwrap();
    bad_crc_wire[35] ^= 0x80; // corrupt CRC32 high bit
    write_all_nonblocking(&mut tty, &bad_crc_wire, tmo)?;
    // Give VMM one notify turn to discard the corrupted buffer before sending valid Ping 502.
    thread::sleep(Duration::from_millis(20));

    let good_after_crc = C2cbFrame::new(
        C2cbKind::Call,
        0,
        502,
        c2c_diag::SERVICE_ID,
        Ping::EXPORT_ID,
        0,
        2_000,
        make_ping_payload(502, c2c_diag::SCHEMA_DIGEST8),
    )
    .unwrap();
    write_all_nonblocking(&mut tty, &good_after_crc.encode().unwrap(), tmo)?;
    let rep_502 = read_next_c2cb(&mut tty, &mut dec, tmo)?;
    if rep_502.header.request_id != 502 || rep_502.header.kind != C2cbKind::ReplyOk {
        return Err(format!(
            "expected ReplyOk for 502 after bad CRC, got {rep_502:?}"
        ));
    }
    let decoded_502: C2cWireReply<PingOut, DiagError> =
        ipc_decode(&rep_502.payload).map_err(|_| "decode 502 failed".to_string())?;
    if decoded_502
        != C2cWireReply::Ok(PingOut {
            nonce: 502,
            service_id: c2c_diag::SERVICE_ID,
            guest_proxied: true,
        })
    {
        return Err(format!("unexpected 502 payload: {decoded_502:?}"));
    }
    println!("AC24_NEG5_BAD_CRC_DROPPED=PASS");

    // 6. Undrained `receiveq` flood: pump 24 requests back-to-back without reading,
    //    verify guest clock/vCPU advances cleanly, then verify <=16 ReplyOk + >=8 Busy Refused!
    let mut flood_blob = Vec::new();
    for rid in 601..=624u64 {
        let f = C2cbFrame::new(
            C2cbKind::Call,
            0,
            rid,
            c2c_diag::SERVICE_ID,
            Ping::EXPORT_ID,
            0,
            2_000,
            make_ping_payload(rid, c2c_diag::SCHEMA_DIGEST8),
        )
        .unwrap();
        flood_blob.extend_from_slice(&f.encode().unwrap());
    }
    let write_start = Instant::now();
    write_all_nonblocking(&mut tty, &flood_blob, tmo)?;
    if write_start.elapsed() > Duration::from_secs(5) {
        return Err(format!(
            "vCPU/port stalled during receiveq flood write ({:?})",
            write_start.elapsed()
        ));
    }
    // Verify guest vCPU timer interrupts continue firing smoothly (bounded upper latency)
    // while 24 replies sit undrained in receiveq.
    let heartbeat_start = Instant::now();
    for beat in 0..5u32 {
        let step_start = Instant::now();
        thread::sleep(Duration::from_millis(20));
        let step_elapsed = step_start.elapsed();
        if step_elapsed > Duration::from_secs(2) {
            return Err(format!(
                "vCPU timer heartbeat {beat} stalled during receiveq flood ({step_elapsed:?})"
            ));
        }
    }
    let total_hb = heartbeat_start.elapsed();
    if total_hb < Duration::from_millis(80) || total_hb > Duration::from_secs(5) {
        return Err(format!(
            "guest clock heartbeat out of bounds during receiveq flood ({total_hb:?})"
        ));
    }

    let mut ok_count = 0usize;
    let mut refused_count = 0usize;
    for _ in 0..24 {
        let r = read_next_c2cb(&mut tty, &mut dec, tmo)?;
        match r.header.kind {
            C2cbKind::ReplyOk => ok_count += 1,
            C2cbKind::ReplyRefused => refused_count += 1,
            other => return Err(format!("unexpected flood reply kind: {other:?}")),
        }
    }
    if ok_count > 16 || refused_count < 8 || ok_count + refused_count != 24 {
        return Err(format!(
            "receiveq 16-slot bound violated: ok={ok_count}, refused={refused_count}"
        ));
    }

    // Recovery check after draining flood
    let rec = C2cbFrame::new(
        C2cbKind::Call,
        0,
        699,
        c2c_diag::SERVICE_ID,
        Ping::EXPORT_ID,
        0,
        2_000,
        make_ping_payload(699, c2c_diag::SCHEMA_DIGEST8),
    )
    .unwrap();
    write_all_nonblocking(&mut tty, &rec.encode().unwrap(), tmo)?;
    let rep_rec = read_next_c2cb(&mut tty, &mut dec, tmo)?;
    if rep_rec.header.request_id != 699 || rep_rec.header.kind != C2cbKind::ReplyOk {
        return Err(format!("post-flood recovery Ping failed: {rep_rec:?}"));
    }
    println!("AC24_NEG6_RECEIVEQ_FLOOD_BOUNDED=PASS (ok={ok_count},refused={refused_count})");
    Ok(())
}

fn send_varlink(sock: &mut UnixStream, json: &str) -> Result<(), String> {
    sock.write_all(json.as_bytes())
        .and_then(|_| sock.write_all(&[0x00]))
        .map_err(|e| format!("varlink write error: {e}"))
}

fn recv_varlink(sock: &mut UnixStream) -> Result<String, String> {
    let mut out = Vec::with_capacity(256);
    let mut b = [0u8; 1];
    loop {
        let n = sock
            .read(&mut b)
            .map_err(|e| format!("varlink read error: {e}"))?;
        if n == 0 {
            return Err("unexpected EOF waiting for Varlink NUL".to_string());
        }
        if b[0] == 0 {
            break;
        }
        out.push(b[0]);
    }
    String::from_utf8(out).map_err(|e| format!("invalid UTF-8 in Varlink reply: {e}"))
}

fn run_varlink_e2e(sock_path: &Path) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sock_path.exists() {
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {}", sock_path.display()));
        }
        thread::sleep(Duration::from_millis(25));
    }

    let meta = fs::metadata(sock_path).map_err(|e| format!("stat socket: {e}"))?;
    let mode = meta.permissions().mode() & 0o777;
    if mode != 0o600 {
        return Err(format!("expected socket mode 0600, got {:04o}", mode));
    }
    println!("VARLINK_SOCK_MODE_0600=PASS");

    let connect = || -> Result<UnixStream, String> {
        let s = UnixStream::connect(sock_path).map_err(|e| format!("connect: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|e| format!("set_read_timeout: {e}"))?;
        Ok(s)
    };

    // 1. GetInfo + GetInterfaceDescription
    let mut s1 = connect()?;
    send_varlink(
        &mut s1,
        r#"{"method":"org.varlink.service.GetInfo","parameters":{}}"#,
    )?;
    let info = recv_varlink(&mut s1)?;
    if !info.contains("org.varlink.service") || !info.contains("org.cellos.c2c.diag") {
        return Err(format!("GetInfo missing interfaces: {info}"));
    }
    send_varlink(
        &mut s1,
        r#"{"method":"org.varlink.service.GetInterfaceDescription","parameters":{"interface":"org.cellos.c2c.diag"}}"#,
    )?;
    let desc = recv_varlink(&mut s1)?;
    if !desc.contains("interface org.cellos.c2c.diag")
        || !desc.contains("method BulkRead")
        || desc.contains("HostOnlyProbe")
    {
        return Err(format!("GetInterfaceDescription mismatch: {desc}"));
    }
    println!("VARLINK_INTROSPECTION=PASS");

    // 2. Ping (`guest_proxied == true`)
    send_varlink(
        &mut s1,
        r#"{"method":"org.cellos.c2c.diag.Ping","parameters":{"nonce":424242}}"#,
    )?;
    let ping = recv_varlink(&mut s1)?;
    if !ping.contains("\"nonce\":424242")
        || !ping.contains("\"service_id\":450")
        || !ping.contains("\"guest_proxied\":true")
    {
        return Err(format!("Ping reply mismatch: {ping}"));
    }
    println!("VARLINK_PING_PROXIED=PASS");

    // 3. Echo Ok + LimitExceeded AppError + HostOnlyProbe Refused
    send_varlink(
        &mut s1,
        r#"{"method":"org.cellos.c2c.diag.Echo","parameters":{"message":"vl","repeat":3}}"#,
    )?;
    let echo_ok = recv_varlink(&mut s1)?;
    if !echo_ok.contains("\"echoed\":\"vlvlvl\"") {
        return Err(format!("Echo reply mismatch: {echo_ok}"));
    }
    send_varlink(
        &mut s1,
        r#"{"method":"org.cellos.c2c.diag.Echo","parameters":{"message":"vl","repeat":999}}"#,
    )?;
    let echo_err = recv_varlink(&mut s1)?;
    if !echo_err.contains("\"error\":\"org.cellos.c2c.diag.LimitExceeded\"") {
        return Err(format!("Echo LimitExceeded mismatch: {echo_err}"));
    }
    send_varlink(
        &mut s1,
        r#"{"method":"org.cellos.c2c.diag.HostOnlyProbe","parameters":{"probe_tag":7}}"#,
    )?;
    let probe_err = recv_varlink(&mut s1)?;
    if !probe_err.contains("\"error\":\"org.cellos.c2c.Refused\"")
        || !probe_err.contains("\"reason\":\"GuestProxyDenied\"")
    {
        return Err(format!("HostOnlyProbe must return GuestProxyDenied Refused: {probe_err}"));
    }
    println!("VARLINK_ECHO_AND_ERRORS=PASS");

    // 4. Oneway Notify
    send_varlink(
        &mut s1,
        r#"{"method":"org.cellos.c2c.diag.Notify","parameters":{"tag":"guest-varlink","code":88},"oneway":true}"#,
    )?;
    drop(s1);
    println!("VARLINK_ONEWAY=PASS");

    // 5. Credit-paced `"more": true` StreamSeq (full 6 items + early disconnect cancel)
    let mut s_stream = connect()?;
    send_varlink(
        &mut s_stream,
        r#"{"method":"org.cellos.c2c.diag.StreamSeq","parameters":{"count":6,"prefix":"gs"},"more":true}"#,
    )?;
    for seq in 0..6 {
        let item = recv_varlink(&mut s_stream)?;
        if !item.contains(&format!("\"seq\":{seq}"))
            || !item.contains(&format!("\"label\":\"gs-{seq}\""))
        {
            return Err(format!("StreamSeq item {seq} mismatch: {item}"));
        }
        let has_cont = item.contains("\"continues\":true");
        if seq < 5 && !has_cont {
            return Err(format!(
                "StreamSeq item {seq} missing continues:true: {item}"
            ));
        }
        if seq == 5 && has_cont {
            return Err(format!(
                "StreamSeq final item 5 must omit continues: {item}"
            ));
        }
    }
    drop(s_stream);

    // Early close after 2 items -> triggers StreamCancel
    let mut s_early = connect()?;
    send_varlink(
        &mut s_early,
        r#"{"method":"org.cellos.c2c.diag.StreamSeq","parameters":{"count":20,"prefix":"cut"},"more":true}"#,
    )?;
    let _ = recv_varlink(&mut s_early)?;
    let _ = recv_varlink(&mut s_early)?;
    drop(s_early);
    println!("VARLINK_STREAM_MORE=PASS");

    // 6. `"upgrade": true` 64 KiB BulkRead + half-close `shutdown(SHUT_WR)` + BulkCredit!
    let mut s_bulk = connect()?;
    send_varlink(
        &mut s_bulk,
        r#"{"method":"org.cellos.c2c.diag.BulkRead","parameters":{"byte_len":65536,"seed":37},"upgrade":true}"#,
    )?;
    let hs = recv_varlink(&mut s_bulk)?;
    if !hs.contains("\"accepted_bytes\":65536") {
        return Err(format!("BulkRead handshake mismatch: {hs}"));
    }
    s_bulk
        .shutdown(Shutdown::Write)
        .map_err(|e| format!("shutdown(SHUT_WR): {e}"))?;
    let mut bulk_data = Vec::with_capacity(65_536);
    s_bulk
        .read_to_end(&mut bulk_data)
        .map_err(|e| format!("read_to_end upgraded bulk: {e}"))?;
    let expected: Vec<u8> = (0..65_536u32).map(|i| (i as u8).wrapping_add(37)).collect();
    if bulk_data.len() != 65_536 || crc32(&bulk_data) != crc32(&expected) {
        return Err(format!(
            "BulkRead 64KiB integrity mismatch: len={} crc=0x{:08x}",
            bulk_data.len(),
            crc32(&bulk_data)
        ));
    }
    println!("VARLINK_UPGRADE_64KIB=PASS");
    println!("C2C_VARLINK_GUEST_E2E_PASS");
    Ok(())
}

fn emit_diag_policy() -> String {
    let d8 = c2c_diag::SCHEMA_DIGEST8;
    format!(
        "# Cellos AC-24 Tier-3 Guest C2C Export Policy (Class S v1)\n\
         version = 1\n\
         allow = 0x01c2:1:0x{d8:016x}:unary:1:5000\n\
         allow = 0x01c2:2:0x{d8:016x}:unary:1:5000\n\
         allow = 0x01c2:3:0x{d8:016x}:oneway:1:5000\n\
         allow = 0x01c2:4:0x{d8:016x}:stream:8:5000\n\
         allow = 0x01c2:5:0x{d8:016x}:bulk:8:5000\n"
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("--emit-diag-policy") => {
            print!("{}", emit_diag_policy());
            Ok(())
        }
        Some("--raw-ac24") => run_raw_ac24_controls(args.get(1).map(PathBuf::from)),
        Some("--varlink-e2e") => {
            let p = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/run/cellos/c2c.sock"));
            run_varlink_e2e(&p)
        }
        _ => Err(
            "usage: c2c-guest-e2e-driver (--emit-diag-policy | --raw-ac24 [dev] | --varlink-e2e [sock])"
                .to_string(),
        ),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            println!("C2C_VARLINK_GUEST_E2E_FAIL:{msg}");
            ExitCode::from(1)
        }
    }
}
