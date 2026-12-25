// SPDX-License-Identifier: Apache-2.0
//! `cellos-guest-bridge` — brokerless Varlink (`/run/cellos/c2c.sock`) daemon for
//! Tier-3 Linux MicroVMs over VirtIO-MMIO Slot 7 (`/dev/hvc0` or `/dev/hvc1`).

#![deny(unsafe_code)]

#[cfg(not(target_os = "linux"))]
compile_error!("cellos-guest-bridge targets Linux Tier-3 guests only");

mod mux;
mod sysfs_port;
mod transcode;
mod varlink;

use std::env;
use std::fs;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use wire::c2c_schema::builtin_interfaces;

use crate::mux::{C2cbTransport, GuestBridgeMux};

const DEFAULT_SOCKET_PATH: &str = "/run/cellos/c2c.sock";
const DEFAULT_SOCKET_MODE: u32 = 0o600;

struct CliConfig {
    socket_path: PathBuf,
    socket_mode: u32,
    device_path: Option<PathBuf>,
    unix_transport: Option<PathBuf>,
}

fn print_usage() {
    eprintln!(
        "Usage: cellos-guest-bridge [--socket <path>] [--socket-mode <octal>] \
         [--device <hvc-path> | --transport unix:<sock-path>]"
    );
}

fn parse_cli(args: &[String]) -> Result<Option<CliConfig>, String> {
    let mut socket_path = PathBuf::from(DEFAULT_SOCKET_PATH);
    let mut socket_mode = DEFAULT_SOCKET_MODE;
    let mut device_path: Option<PathBuf> = None;
    let mut unix_transport: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            "--socket" => {
                i += 1;
                let val = args.get(i).ok_or("--socket requires a path")?;
                socket_path = PathBuf::from(val);
            }
            "--socket-mode" => {
                i += 1;
                let val = args.get(i).ok_or("--socket-mode requires octal mode")?;
                let trimmed = val.trim_start_matches("0o");
                socket_mode = u32::from_str_radix(trimmed, 8)
                    .map_err(|_| format!("invalid octal --socket-mode '{val}'"))?;
            }
            "--device" => {
                i += 1;
                let val = args.get(i).ok_or("--device requires a /dev/hvcN path")?;
                device_path = Some(PathBuf::from(val));
            }
            "--transport" => {
                i += 1;
                let val = args.get(i).ok_or("--transport requires unix:<path>")?;
                let path_str = val
                    .strip_prefix("unix:")
                    .or_else(|| val.strip_prefix("unix-pair:"))
                    .ok_or("--transport must use unix:<path> or unix-pair:<path>")?;
                unix_transport = Some(PathBuf::from(path_str));
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
        i += 1;
    }

    Ok(Some(CliConfig {
        socket_path,
        socket_mode,
        device_path,
        unix_transport,
    }))
}

fn bind_varlink_listener(socket_path: &Path, mode: u32) -> Result<UnixListener, String> {
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
        }
    }
    if socket_path.exists() {
        let _ = fs::remove_file(socket_path);
    }
    sysfs_port::bind_unix_listener_restricted(socket_path, mode).map_err(|e| {
        format!(
            "failed to bind/chmod {:04o} '{}': {e}",
            mode,
            socket_path.display()
        )
    })
}

fn run_event_loop<T: C2cbTransport>(mut mux: GuestBridgeMux<T>) {
    loop {
        if !mux.step() {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cfg = match parse_cli(&args) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("cellos-guest-bridge: {msg}");
            print_usage();
            return ExitCode::from(2);
        }
    };

    let exported: Vec<_> = builtin_interfaces()
        .iter()
        .copied()
        .filter(|iface| iface.methods.iter().any(|m| m.guest_exportable))
        .collect();

    let listener = match bind_varlink_listener(&cfg.socket_path, cfg.socket_mode) {
        Ok(l) => l,
        Err(msg) => {
            eprintln!("cellos-guest-bridge: {msg}");
            return ExitCode::from(1);
        }
    };

    if let Some(sock_target) = cfg.unix_transport {
        let stream = match UnixStream::connect(&sock_target) {
            Ok(s) => s,
            Err(e) => {
                eprintln!(
                    "cellos-guest-bridge: connect transport '{}': {e}",
                    sock_target.display()
                );
                return ExitCode::from(1);
            }
        };
        if let Err(e) = stream.set_nonblocking(true) {
            eprintln!("cellos-guest-bridge: set_nonblocking failed: {e}");
            return ExitCode::from(1);
        }
        match GuestBridgeMux::new(listener, stream, exported) {
            Ok(mux) => run_event_loop(mux),
            Err(e) => {
                eprintln!("cellos-guest-bridge: init failed: {e}");
                return ExitCode::from(1);
            }
        }
    } else {
        let dev_path = match cfg.device_path {
            Some(p) => p,
            None => match sysfs_port::discover_slot7_hvc_in(
                Path::new("/sys/class/tty"),
                Some(Path::new("/proc/iomem")),
                Path::new("/dev"),
            ) {
                Ok(p) => p,
                Err(msg) => {
                    eprintln!("cellos-guest-bridge: {msg}");
                    return ExitCode::from(1);
                }
            },
        };
        let tty_file = match sysfs_port::open_raw_nonblocking_tty(&dev_path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!(
                    "cellos-guest-bridge: open raw tty '{}': {e}",
                    dev_path.display()
                );
                return ExitCode::from(1);
            }
        };
        match GuestBridgeMux::new(listener, tty_file, exported) {
            Ok(mux) => run_event_loop(mux),
            Err(e) => {
                eprintln!("cellos-guest-bridge: init failed: {e}");
                return ExitCode::from(1);
            }
        }
    }

    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use wire::c2c_diag::{
        self, BulkReadIn, BulkReadOut, DiagError, EchoIn, EchoMeta, EchoOut, StreamSeqIn,
        StreamSeqItem,
    };
    use wire::c2c_guest_bridge::{
        C2cbFrame, C2cbKind, C2cbStreamDecoder, C2CB_FLAG_CONTINUES, C2CB_FLAG_FIN_TX,
        C2CB_FLAG_UPGRADED,
    };
    use wire::c2c_schema::{
        C2cMethodHeader, C2cWireReply, EXPORT_ID_STREAM_CANCEL, EXPORT_ID_STREAM_PULL,
    };
    use wire::c2c_stream::{StreamChunk, StreamOpen, StreamTail};
    use wire::c2c_upgrade::crc32;
    use wire::ipc::{decode as ipc_decode, encode as ipc_encode};

    fn temp_sock_path(tag: &str) -> PathBuf {
        env::temp_dir().join(format!(
            "cellos-gb-{tag}-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn send_varlink(sock: &mut UnixStream, json: &str) {
        sock.write_all(json.as_bytes()).unwrap();
        sock.write_all(&[0x00]).unwrap();
    }

    fn read_varlink(sock: &mut UnixStream) -> String {
        let mut buf = Vec::new();
        let mut b = [0u8; 1];
        loop {
            let n = sock.read(&mut b).unwrap();
            assert!(n == 1, "unexpected EOF waiting for Varlink NUL");
            if b[0] == 0 {
                break;
            }
            buf.push(b[0]);
        }
        String::from_utf8(buf).unwrap()
    }

    fn read_host_frame(host: &mut UnixStream, dec: &mut C2cbStreamDecoder) -> C2cbFrame {
        let mut scratch = [0u8; 4096];
        loop {
            if let Some(frame) = dec.pop_frame().unwrap() {
                return frame;
            }
            let n = host.read(&mut scratch).unwrap();
            assert!(n > 0, "transport closed unexpectedly");
            dec.push_bytes(&scratch[..n]).unwrap();
        }
    }

    #[test]
    fn varlink_introspection_and_8_concurrent_clients_multiplex_without_hol_blocking() {
        let sock_path = temp_sock_path("mux8");
        let listener = bind_varlink_listener(&sock_path, 0o600).unwrap();
        let (bridge_end, mut host_end) = UnixStream::pair().unwrap();
        bridge_end.set_nonblocking(true).unwrap();
        host_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let active_clients = Arc::new(AtomicUsize::new(usize::MAX));
        let stop_bg = Arc::clone(&stop);
        let active_bg = Arc::clone(&active_clients);
        let bg = thread::spawn(move || {
            let mut mux =
                GuestBridgeMux::new(listener, bridge_end, vec![&c2c_diag::DESCRIPTOR]).unwrap();
            while !stop_bg.load(Ordering::Relaxed) {
                let progressed = mux.step();
                active_bg.store(mux.active_clients(), Ordering::Relaxed);
                if !progressed {
                    thread::sleep(Duration::from_micros(200));
                }
            }
        });

        // 1. Verify `org.varlink.service.GetInfo` & `GetInterfaceDescription` + negative uint check
        let mut intro_client = UnixStream::connect(&sock_path).unwrap();
        send_varlink(
            &mut intro_client,
            r#"{"method":"org.varlink.service.GetInfo","parameters":{}}"#,
        );
        let info_json = read_varlink(&mut intro_client);
        assert!(info_json.contains("org.varlink.service"));
        assert!(info_json.contains("org.cellos.c2c.diag"));

        send_varlink(
            &mut intro_client,
            r#"{"method":"org.varlink.service.GetInterfaceDescription","parameters":{"interface":"org.cellos.c2c.diag"}}"#,
        );
        let idl_json = read_varlink(&mut intro_client);
        assert!(idl_json.contains("interface org.cellos.c2c.diag"));

        // Negative integer for `u32` repeat MUST fail closed locally with InvalidParameter
        send_varlink(
            &mut intro_client,
            r#"{"method":"org.cellos.c2c.diag.Echo","parameters":{"message":"bad","repeat":-3}}"#,
        );
        let neg_err = read_varlink(&mut intro_client);
        assert!(neg_err.contains("org.varlink.service.InvalidParameter"));
        drop(intro_client);

        // 2. Connect 8 concurrent clients: hold Client #0's slow RPC while answering #1..=7 first!
        let mut clients: Vec<UnixStream> = (0..8)
            .map(|i| {
                let mut c = UnixStream::connect(&sock_path).unwrap();
                c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                send_varlink(
                    &mut c,
                    &format!(
                        r#"{{"method":"org.cellos.c2c.diag.Echo","parameters":{{"message":"c{i}","repeat":{}}}}}"#,
                        i + 1
                    ),
                );
                c
            })
            .collect();

        let mut host_dec = C2cbStreamDecoder::new();
        let mut seen_calls: Vec<C2cbFrame> = Vec::with_capacity(8);
        for _ in 0..8 {
            let f = read_host_frame(&mut host_end, &mut host_dec);
            assert_eq!(f.header.kind, C2cbKind::Call);
            seen_calls.push(f);
        }

        // Identify the slow request for Client #0 (`message == "c0"`)
        let mut slow_frame: Option<C2cbFrame> = None;
        for f in seen_calls {
            let (hdr, body) = C2cMethodHeader::decode_from_window(&f.payload).unwrap();
            assert_eq!(hdr.schema_digest8, c2c_diag::SCHEMA_DIGEST8);
            let req: EchoIn = ipc_decode(body).unwrap();
            if req.message == "c0" {
                slow_frame = Some(f);
                continue;
            }
            let wire_rep = C2cWireReply::<EchoOut, DiagError>::Ok(EchoOut {
                echoed: format!("fast-{}", req.message),
                meta: EchoMeta {
                    repeats: req.repeat,
                    byte_len: req.message.len() as u32,
                },
            });
            let mut rbuf = [0u8; 256];
            let payload = ipc_encode(&wire_rep, &mut rbuf).unwrap().to_vec();
            let reply_frame = C2cbFrame::new(
                C2cbKind::ReplyOk,
                0,
                f.header.request_id,
                f.header.service_id,
                f.header.export_id,
                0,
                0,
                payload,
            )
            .unwrap();
            host_end.write_all(&reply_frame.encode().unwrap()).unwrap();
        }

        // Clients #1..=7 MUST all receive their replies BEFORE Client #0 is answered!
        for (i, client) in clients.iter_mut().enumerate().take(8).skip(1) {
            let rep = read_varlink(client);
            assert!(
                rep.contains(&format!("\"echoed\":\"fast-c{i}\"")),
                "unexpected reply for client {i}: {rep}"
            );
        }

        // Finally answer Client #0
        let f0 = slow_frame.expect("found client 0 call");
        let wire_rep0 = C2cWireReply::<EchoOut, DiagError>::Ok(EchoOut {
            echoed: "slow-c0-done".to_string(),
            meta: EchoMeta {
                repeats: 1,
                byte_len: 2,
            },
        });
        let mut rbuf0 = [0u8; 256];
        let payload0 = ipc_encode(&wire_rep0, &mut rbuf0).unwrap().to_vec();
        let reply0 = C2cbFrame::new(
            C2cbKind::ReplyOk,
            0,
            f0.header.request_id,
            f0.header.service_id,
            f0.header.export_id,
            0,
            0,
            payload0,
        )
        .unwrap();
        host_end.write_all(&reply0.encode().unwrap()).unwrap();
        let rep0 = read_varlink(&mut clients[0]);
        assert!(rep0.contains("\"echoed\":\"slow-c0-done\""));

        // Drop all 8 clients and verify the real running mux reaps every connection slot back to 0.
        drop(clients);
        let reap_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while active_clients.load(Ordering::Relaxed) != 0
            && std::time::Instant::now() < reap_deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            active_clients.load(Ordering::Relaxed),
            0,
            "real mux must reap all 8 disconnected clients"
        );

        stop.store(true, Ordering::Relaxed);
        let _ = bg.join();
        let _ = fs::remove_file(&sock_path);
    }

    #[test]
    fn credit_paced_streaming_and_early_disconnect_emits_stream_cancel() {
        let sock_path = temp_sock_path("stream");
        let listener = bind_varlink_listener(&sock_path, 0o600).unwrap();
        let (bridge_end, mut host_end) = UnixStream::pair().unwrap();
        bridge_end.set_nonblocking(true).unwrap();
        host_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let active_clients = Arc::new(AtomicUsize::new(usize::MAX));
        let stop_bg = Arc::clone(&stop);
        let active_bg = Arc::clone(&active_clients);
        let bg = thread::spawn(move || {
            let mut mux =
                GuestBridgeMux::new(listener, bridge_end, vec![&c2c_diag::DESCRIPTOR]).unwrap();
            while !stop_bg.load(Ordering::Relaxed) {
                let progressed = mux.step();
                active_bg.store(mux.active_clients(), Ordering::Relaxed);
                if !progressed {
                    thread::sleep(Duration::from_micros(200));
                }
            }
        });

        let mut client = UnixStream::connect(&sock_path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        send_varlink(
            &mut client,
            r#"{"method":"org.cellos.c2c.diag.StreamSeq","parameters":{"count":10,"prefix":"item"},"more":true}"#,
        );

        let mut dec = C2cbStreamDecoder::new();
        let open_frame = read_host_frame(&mut host_end, &mut dec);
        assert_eq!(open_frame.header.kind, C2cbKind::StreamOpen);
        assert_eq!(open_frame.header.credit, 4);
        let (_hdr, body) = C2cMethodHeader::decode_from_window(&open_frame.payload).unwrap();
        let decoded_open: StreamOpen<StreamSeqIn> = ipc_decode(body).unwrap();
        assert_eq!(decoded_open.initial_credit, 4);
        assert_eq!(decoded_open.request.count, 10);

        // Host replies with batch 1 (`items 0..4`, `Continues`)
        let chunk1 =
            C2cWireReply::<StreamChunk<StreamSeqItem, DiagError>, DiagError>::Ok(StreamChunk {
                stream_id: open_frame.header.request_id,
                seq: 0,
                items: (0..4)
                    .map(|seq| StreamSeqItem {
                        seq,
                        label: format!("item-{seq}"),
                    })
                    .collect(),
                tail: StreamTail::Continues,
            });
        let mut rbuf = [0u8; 512];
        let payload1 = ipc_encode(&chunk1, &mut rbuf).unwrap().to_vec();
        let rep1 = C2cbFrame::new(
            C2cbKind::ReplyOk,
            C2CB_FLAG_CONTINUES,
            open_frame.header.request_id,
            open_frame.header.service_id,
            open_frame.header.export_id,
            0,
            0,
            payload1,
        )
        .unwrap();
        host_end.write_all(&rep1.encode().unwrap()).unwrap();

        // Client reads 3 items, then drops the socket early (`take 3`)!
        for expected in 0..3 {
            let msg = read_varlink(&mut client);
            assert!(msg.contains(&format!("\"seq\":{expected}")));
            assert!(msg.contains("\"continues\":true"));
        }
        // Pull frame arrived once socket buffer drained, then client drops -> StreamCancel!
        let next_f = read_host_frame(&mut host_end, &mut dec);
        assert_eq!(next_f.header.kind, C2cbKind::StreamPull);
        assert_eq!(next_f.header.export_id, EXPORT_ID_STREAM_PULL);

        drop(client);

        let cancel_f = read_host_frame(&mut host_end, &mut dec);
        assert_eq!(cancel_f.header.kind, C2cbKind::StreamCancel);
        assert_eq!(cancel_f.header.export_id, EXPORT_ID_STREAM_CANCEL);
        assert_eq!(cancel_f.header.request_id, open_frame.header.request_id);

        let reap_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while active_clients.load(Ordering::Relaxed) != 0
            && std::time::Instant::now() < reap_deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            active_clients.load(Ordering::Relaxed),
            0,
            "real mux must reap streaming client after early disconnect"
        );

        stop.store(true, Ordering::Relaxed);
        let _ = bg.join();
        let _ = fs::remove_file(&sock_path);
    }

    #[test]
    fn upgraded_bulk_64kib_replenishes_credit_honors_half_close_and_aborts_on_crash() {
        let sock_path = temp_sock_path("bulk64k");
        let listener = bind_varlink_listener(&sock_path, 0o600).unwrap();
        let (bridge_end, mut host_end) = UnixStream::pair().unwrap();
        bridge_end.set_nonblocking(true).unwrap();
        host_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let active_clients = Arc::new(AtomicUsize::new(usize::MAX));
        let stop_bg = Arc::clone(&stop);
        let active_bg = Arc::clone(&active_clients);
        let bg = thread::spawn(move || {
            let mut mux =
                GuestBridgeMux::new(listener, bridge_end, vec![&c2c_diag::DESCRIPTOR]).unwrap();
            while !stop_bg.load(Ordering::Relaxed) {
                let progressed = mux.step();
                active_bg.store(mux.active_clients(), Ordering::Relaxed);
                if !progressed {
                    thread::sleep(Duration::from_micros(200));
                }
            }
        });

        let mut dec = C2cbStreamDecoder::new();

        // ── Case A: Unidirectional 64 KiB `BulkRead` + client `shutdown(SHUT_WR)` -> `FIN_TX` ──
        let mut client_ok = UnixStream::connect(&sock_path).unwrap();
        client_ok
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        send_varlink(
            &mut client_ok,
            r#"{"method":"org.cellos.c2c.diag.BulkRead","parameters":{"byte_len":65536,"seed":42},"upgrade":true}"#,
        );

        let open_a = read_host_frame(&mut host_end, &mut dec);
        assert_eq!(open_a.header.kind, C2cbKind::BulkOpen);
        assert_ne!(open_a.header.flags & C2CB_FLAG_UPGRADED, 0);
        let mut window_avail = open_a.header.credit as usize;
        assert_eq!(window_avail, 16_384);

        let (_hdr, body_a) = C2cMethodHeader::decode_from_window(&open_a.payload).unwrap();
        let req_a: BulkReadIn = ipc_decode(body_a).unwrap();
        assert_eq!(req_a.byte_len, 65_536);

        let expected_data: Vec<u8> = (0..65_536u32)
            .map(|i| (i as u8).wrapping_add(req_a.seed))
            .collect();
        let expected_crc = crc32(&expected_data);

        // Send upgraded handshake acceptance
        let hs_rep = C2cWireReply::<BulkReadOut, DiagError>::Ok(BulkReadOut {
            accepted_bytes: 65_536,
            expected_crc32: expected_crc,
        });
        let mut rbuf = [0u8; 256];
        let hs_bytes = ipc_encode(&hs_rep, &mut rbuf).unwrap().to_vec();
        let hs_frame = C2cbFrame::new(
            C2cbKind::ReplyOk,
            C2CB_FLAG_UPGRADED,
            open_a.header.request_id,
            open_a.header.service_id,
            open_a.header.export_id,
            16_384,
            0,
            hs_bytes.clone(),
        )
        .unwrap();
        host_end.write_all(&hs_frame.encode().unwrap()).unwrap();

        let hs_json = read_varlink(&mut client_ok);
        assert!(hs_json.contains("\"accepted_bytes\":65536"));

        // Client half-closes write direction (`shutdown(SHUT_WR)`) while continuing to read 64 KiB!
        client_ok.shutdown(Shutdown::Write).unwrap();

        // Client reader thread drains all 64 KiB until clean EOF (`host_fin_tx`)
        let reader_join = thread::spawn(move || {
            let mut out = Vec::new();
            client_ok.read_to_end(&mut out).unwrap();
            out
        });

        let mut sent = 0usize;
        let mut saw_guest_fin_tx = false;
        let mut credit_grants_seen = 0usize;

        while sent < expected_data.len() || !saw_guest_fin_tx {
            while sent < expected_data.len() && window_avail > 0 {
                let take = (expected_data.len() - sent).min(window_avail).min(3_584);
                let is_last = sent + take == expected_data.len();
                let mut flags = C2CB_FLAG_UPGRADED;
                if is_last {
                    flags |= C2CB_FLAG_FIN_TX;
                }
                let bf = C2cbFrame::new(
                    C2cbKind::BulkChunk,
                    flags,
                    open_a.header.request_id,
                    open_a.header.service_id,
                    open_a.header.export_id,
                    0,
                    0,
                    expected_data[sent..sent + take].to_vec(),
                )
                .unwrap();
                host_end.write_all(&bf.encode().unwrap()).unwrap();
                sent += take;
                window_avail -= take;
            }
            if sent < expected_data.len() || !saw_guest_fin_tx {
                let ctrl = read_host_frame(&mut host_end, &mut dec);
                assert_eq!(ctrl.header.request_id, open_a.header.request_id);
                match ctrl.header.kind {
                    C2cbKind::BulkCredit => {
                        window_avail += ctrl.header.credit as usize;
                        credit_grants_seen += 1;
                    }
                    C2cbKind::BulkChunk if (ctrl.header.flags & C2CB_FLAG_FIN_TX) != 0 => {
                        saw_guest_fin_tx = true;
                    }
                    other => panic!("unexpected control frame during clean 64KiB bulk: {other:?}"),
                }
            }
        }

        let received_64k = reader_join.join().unwrap();
        assert_eq!(received_64k.len(), 65_536);
        assert_eq!(crc32(&received_64k), expected_crc);
        assert!(saw_guest_fin_tx, "SHUT_WR must emit FIN_TX");
        assert!(
            credit_grants_seen >= 3,
            "64 KiB unidirectional stream must replenish BulkCredit across 16 KiB window"
        );

        // ── Case B: Abrupt client crash (`close`/`SIGKILL`) mid-stream -> `BulkAbort (15)` ──
        let mut client_crash = UnixStream::connect(&sock_path).unwrap();
        send_varlink(
            &mut client_crash,
            r#"{"method":"org.cellos.c2c.diag.BulkRead","parameters":{"byte_len":65536,"seed":9},"upgrade":true}"#,
        );
        let open_b = read_host_frame(&mut host_end, &mut dec);
        assert_eq!(open_b.header.kind, C2cbKind::BulkOpen);

        let hs_b = C2cbFrame::new(
            C2cbKind::ReplyOk,
            C2CB_FLAG_UPGRADED,
            open_b.header.request_id,
            open_b.header.service_id,
            open_b.header.export_id,
            16_384,
            0,
            hs_bytes,
        )
        .unwrap();
        host_end.write_all(&hs_b.encode().unwrap()).unwrap();
        let _ = read_varlink(&mut client_crash);

        // Host sends first 2 KiB WITHOUT `FIN_TX`, client reads 1 KiB then crashes (`drop`)!
        let chunk_b1 = C2cbFrame::new(
            C2cbKind::BulkChunk,
            C2CB_FLAG_UPGRADED,
            open_b.header.request_id,
            open_b.header.service_id,
            open_b.header.export_id,
            0,
            0,
            vec![0x77u8; 2048],
        )
        .unwrap();
        host_end.write_all(&chunk_b1.encode().unwrap()).unwrap();
        let mut partial = [0u8; 1024];
        client_crash.read_exact(&mut partial).unwrap();
        drop(client_crash); // simulates client SIGKILL (both read & write directions closed!)

        // Bridge MUST emit `BulkAbort (15)`, NEVER `FIN_TX`!
        loop {
            let f = read_host_frame(&mut host_end, &mut dec);
            if f.header.request_id != open_b.header.request_id {
                continue;
            }
            assert_ne!(
                f.header.flags & C2CB_FLAG_FIN_TX,
                C2CB_FLAG_FIN_TX,
                "crashed client must NOT emit clean FIN_TX"
            );
            if f.header.kind == C2cbKind::BulkAbort {
                break;
            }
        }

        let reap_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while active_clients.load(Ordering::Relaxed) != 0
            && std::time::Instant::now() < reap_deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            active_clients.load(Ordering::Relaxed),
            0,
            "real mux must reap bulk clients after completion and crash"
        );

        stop.store(true, Ordering::Relaxed);
        let _ = bg.join();
        let _ = fs::remove_file(&sock_path);
    }

    #[test]
    fn h3_oversized_messages_reap_cleanly_h4_resyncs_magic_and_method_guest_exportable_enforced() {
        let sock_path = temp_sock_path("h3-h4");
        let listener = bind_varlink_listener(&sock_path, 0o600).unwrap();
        let (bridge_end, mut host_end) = UnixStream::pair().unwrap();
        bridge_end.set_nonblocking(true).unwrap();
        host_end
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let mut mux =
            GuestBridgeMux::new(listener, bridge_end, vec![&c2c_diag::DESCRIPTOR]).unwrap();

        // 1) H-3: 40 oversized messages (> MAX_CLIENT_CONNS = 32) must flush error + reap cleanly!
        let oversized = format!(
            "{{\"method\":\"org.cellos.c2c.diag.Echo\",\"parameters\":{{\"message\":\"{}\",\"repeat\":1}}}}",
            "x".repeat(varlink::MAX_VARLINK_MSG_BYTES + 64)
        );
        for _ in 0..40 {
            let mut c = UnixStream::connect(&sock_path).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            send_varlink(&mut c, &oversized);
            for _ in 0..20 {
                mux.step();
                if mux.active_clients() == 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
            let reply = read_varlink(&mut c);
            assert!(
                reply.contains("org.varlink.service.InvalidParameter"),
                "expected InvalidParameter for oversized message, got: {reply}"
            );
            drop(c);
            for _ in 0..10 {
                mux.step();
            }
            assert_eq!(mux.active_clients(), 0, "H-3: client slot must be reaped");
        }

        // 2) Method-level `guest_exportable` enforcement (`HostOnlyProbe` refused locally!)
        //    + pipelining `"upgrade"` inside string parameters must NOT break pipelining!
        let mut client = UnixStream::connect(&sock_path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        send_varlink(
            &mut client,
            r#"{"method":"org.cellos.c2c.diag.HostOnlyProbe","parameters":{"probe_tag":1}}"#,
        );
        send_varlink(
            &mut client,
            r#"{"method":"org.cellos.c2c.diag.Echo","parameters":{"message":"has \"upgrade\" word","repeat":1},"upgrade":false}"#,
        );
        send_varlink(
            &mut client,
            r#"{"method":"org.varlink.service.GetInfo","parameters":{}}"#,
        );

        let mut dec = C2cbStreamDecoder::new();
        // Drive mux until Echo frame arrives on host_end (HostOnlyProbe must NEVER reach host_end!)
        let echo_frame = loop {
            mux.step();
            host_end.set_nonblocking(true).unwrap();
            let mut tmp = [0u8; 4096];
            if let Ok(n) = host_end.read(&mut tmp) {
                dec.push_bytes(&tmp[..n]).unwrap();
                if let Ok(Some(f)) = dec.pop_frame() {
                    break f;
                }
            }
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(
            echo_frame.header.export_id,
            wire::c2c_diag::Echo::EXPORT_ID,
            "HostOnlyProbe must be refused locally before C2CB; Echo must arrive first"
        );

        // 3) H-4: Inject corrupt garbage + bad CRC frame right before the valid Echo reply!
        let echo_rep = C2cWireReply::<EchoOut, DiagError>::Ok(EchoOut {
            echoed: String::from("has \"upgrade\" word"),
            meta: EchoMeta {
                repeats: 1,
                byte_len: 18,
            },
        });
        let mut rbuf = [0u8; 256];
        let rep_bytes = ipc_encode(&echo_rep, &mut rbuf).unwrap().to_vec();
        let valid_reply = C2cbFrame::new(
            C2cbKind::ReplyOk,
            0,
            echo_frame.header.request_id,
            echo_frame.header.service_id,
            echo_frame.header.export_id,
            0,
            0,
            rep_bytes,
        )
        .unwrap();
        let mut bad_crc = valid_reply.encode().unwrap();
        bad_crc[35] ^= 0xFF;
        let mut corrupt_stream = b"\xDE\xAD\xBE\xEF".to_vec();
        corrupt_stream.extend_from_slice(&bad_crc);
        corrupt_stream.extend_from_slice(&valid_reply.encode().unwrap());
        host_end.write_all(&corrupt_stream).unwrap();

        for _ in 0..50 {
            mux.step();
            thread::sleep(Duration::from_millis(1));
        }

        // First reply: local refusal for HostOnlyProbe
        let r1 = read_varlink(&mut client);
        assert!(r1.contains("org.cellos.c2c.Refused"), "got {r1}");
        // Second reply: Echo succeeded AFTER resyncing past garbage + bad CRC!
        let r2 = read_varlink(&mut client);
        assert!(r2.contains("has \\\"upgrade\\\" word"), "got {r2}");
        // Third reply: pipelined GetInfo right behind Echo with `"upgrade"` in its message!
        let r3 = read_varlink(&mut client);
        assert!(r3.contains("cellos-guest-bridge"), "got {r3}");

        // 4) Duplicate JSON key must be rejected cleanly
        send_varlink(
            &mut client,
            r#"{"method":"org.cellos.c2c.diag.Ping","parameters":{"nonce":1,"nonce":2}}"#,
        );
        for _ in 0..20 {
            mux.step();
            thread::sleep(Duration::from_millis(1));
        }
        let r4 = read_varlink(&mut client);
        assert!(r4.contains("InvalidParameter"), "got {r4}");

        drop(client);
        for _ in 0..10 {
            mux.step();
        }
        assert_eq!(mux.active_clients(), 0);
        let _ = fs::remove_file(&sock_path);
    }
}
