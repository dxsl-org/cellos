//! The session channel as a client sees it: requests become shell actions, launch and
//! exit are reported with the RFC 4254 replies, and output respects the client's window.

use super::*;
use crate::session::SessionPhase;
use ed25519_compact::{KeyPair, Seed};

fn entropy(buf: &mut [u8]) -> bool {
    buf.fill(7);
    true
}

fn active() -> SshSession {
    let mut s = SshSession::new(
        KeyPair::from_seed(Seed::new([0x22; 32])),
        entropy,
        Vec::new(),
    );
    s.phase = SessionPhase::ActiveSession;
    s
}

fn open(s: &mut SshSession, window: u32, max_packet: u32) {
    let mut w = PacketWriter::new();
    w.write_byte(SSH_MSG_CHANNEL_OPEN);
    w.write_string(b"session");
    w.write_u32(9); // client channel
    w.write_u32(window);
    w.write_u32(max_packet);
    let replies = s.dispatch(w.as_slice());
    assert_eq!(replies[0][0], SSH_MSG_CHANNEL_OPEN_CONFIRMATION);
}

fn request(name: &[u8], want_reply: bool, extra: impl FnOnce(&mut PacketWriter)) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_byte(SSH_MSG_CHANNEL_REQUEST);
    w.write_u32(SERVER_CHANNEL);
    w.write_string(name);
    w.write_bool(want_reply);
    extra(&mut w);
    w.as_slice().to_vec()
}

fn pty_req(cols: u32, rows: u32) -> Vec<u8> {
    request(b"pty-req", true, |w| {
        w.write_string(b"xterm-256color");
        w.write_u32(cols);
        w.write_u32(rows);
        w.write_u32(0);
        w.write_u32(0);
        w.write_string(b"\0");
    })
}

fn exec(line: &str) -> Vec<u8> {
    request(b"exec", true, |w| w.write_string(line.as_bytes()))
}

fn data(msg: u8, bytes: &[u8]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_byte(msg);
    w.write_u32(SERVER_CHANNEL);
    w.write_string(bytes);
    w.as_slice().to_vec()
}

/// Plaintext packets (the cipher before NEWKEYS) back into payloads.
fn payloads(mut wire: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while !wire.is_empty() {
        let len = u32::from_be_bytes(wire[..4].try_into().unwrap()) as usize;
        let pad = wire[4] as usize;
        out.push(wire[5..4 + len - pad].to_vec());
        wire = &wire[4 + len..];
    }
    out
}

/// `(stderr, bytes)` of every data message, then the remaining message types.
fn split(payloads: &[Vec<u8>]) -> (Vec<(bool, Vec<u8>)>, Vec<u8>) {
    let mut data = Vec::new();
    let mut other = Vec::new();
    for p in payloads {
        let mut r = PacketReader::new(&p[1..]);
        assert_eq!(r.read_u32(), Some(9), "addressed to the client's channel");
        match p[0] {
            SSH_MSG_CHANNEL_DATA => data.push((false, r.read_string().unwrap().to_vec())),
            SSH_MSG_CHANNEL_EXTENDED_DATA => {
                assert_eq!(r.read_u32(), Some(EXTENDED_STDERR));
                data.push((true, r.read_string().unwrap().to_vec()));
            }
            msg => other.push(msg),
        }
    }
    (data, other)
}

fn exit_status(payload: &[u8]) -> Option<u32> {
    let mut r = PacketReader::new(&payload[5..]);
    (r.read_string()? == b"exit-status").then_some(())?;
    r.read_bool()?;
    r.read_u32()
}

#[test]
fn exec_starts_a_shell_and_reports_its_real_exit_status() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    assert!(
        s.dispatch(&exec("  ls /bin  ")).is_empty(),
        "reply waits for the launch"
    );
    assert_eq!(
        s.take_actions(),
        [ShellAction::Start {
            command: Some(String::from("ls /bin")),
            rows: DEFAULT_ROWS,
            cols: DEFAULT_COLS,
            pty: false,
        }]
    );
    let started = payloads(&s.start_result(true));
    assert_eq!(started.len(), 1);
    assert_eq!(started[0][0], SSH_MSG_CHANNEL_SUCCESS);

    let out = payloads(&s.queue_output(false, b"a\nb\n"));
    let err = payloads(&s.queue_output(true, b"oops\n"));
    let (data, _) = split(&[out, err].concat());
    // No pty: bytes pass through untranslated, stderr as extended data.
    assert_eq!(
        data,
        [(false, b"a\nb\n".to_vec()), (true, b"oops\n".to_vec())]
    );

    let trailer = payloads(&s.finish(Some(3)));
    let types: Vec<u8> = trailer.iter().map(|p| p[0]).collect();
    assert_eq!(
        types,
        [
            SSH_MSG_CHANNEL_REQUEST,
            SSH_MSG_CHANNEL_EOF,
            SSH_MSG_CHANNEL_CLOSE
        ]
    );
    assert_eq!(exit_status(&trailer[0]), Some(3));
    assert_eq!(s.phase, SessionPhase::Closed);
    assert!(s.queue_output(false, b"late").is_empty());
}

#[test]
fn a_failed_launch_is_refused_and_ends_with_127() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    s.dispatch(&request(b"shell", true, |_| {}));
    assert!(matches!(
        s.take_actions()[..],
        [ShellAction::Start { command: None, .. }]
    ));
    let out = payloads(&s.start_result(false));
    assert_eq!(out[0][0], SSH_MSG_CHANNEL_FAILURE);
    let (data, rest) = split(&out[1..]);
    assert!(data[0].0, "the reason goes to stderr");
    assert_eq!(
        rest,
        [
            SSH_MSG_CHANNEL_REQUEST,
            SSH_MSG_CHANNEL_EOF,
            SSH_MSG_CHANNEL_CLOSE
        ]
    );
    assert_eq!(exit_status(&out[out.len() - 3]), Some(127));
    assert_eq!(s.phase, SessionPhase::Closed);
}

#[test]
fn pty_sizes_are_clamped_and_follow_window_change_and_output_gets_crlf() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    let replies = s.dispatch(&pty_req(10_000, 0));
    assert_eq!(replies[0][0], SSH_MSG_CHANNEL_SUCCESS);
    s.dispatch(&request(b"shell", false, |_| {}));
    assert_eq!(
        s.take_actions(),
        [ShellAction::Start {
            command: None,
            rows: DEFAULT_ROWS,
            cols: 512,
            pty: true,
        }]
    );
    assert!(s.start_result(true).is_empty(), "no reply was wanted");

    let change = request(b"window-change", false, |w| {
        w.write_u32(512);
        w.write_u32(256);
        w.write_u32(0);
        w.write_u32(0);
    });
    assert!(s.dispatch(&change).is_empty());
    // 256 × 512 cells exceeds the owner's 131072 bound.
    assert_eq!(
        s.take_actions(),
        [ShellAction::Resize {
            rows: 256,
            cols: 512
        }]
    );
    assert_eq!(fit_size(256, 512), (256, 512));
    assert_eq!(fit_size(256, 600), (256, 512));
    assert_eq!(fit_size(300, 512), (256, 512));
    let (rows, cols) = fit_size(256, 512);
    assert!(u32::from(rows) * u32::from(cols) <= 131_072);

    let (data, _) = split(&payloads(&s.queue_output(false, b"x\ny\r\n")));
    assert_eq!(data[0].1, b"x\r\ny\r\n");
    // State crosses chunk boundaries: "\r" then "\n" is already CR LF.
    s.queue_output(false, b"z\r");
    let (data, _) = split(&payloads(&s.queue_output(false, b"\n")));
    assert_eq!(data[0].1, b"\n");
}

#[test]
fn input_eof_and_close_reach_the_shell_only_while_it_runs() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    // Before shell/exec: typed bytes have nowhere to go.
    s.dispatch(&data(SSH_MSG_CHANNEL_DATA, b"early"));
    assert!(s.take_actions().is_empty());
    s.dispatch(&request(b"shell", true, |_| {}));
    s.take_actions();
    s.start_result(true);
    s.dispatch(&data(SSH_MSG_CHANNEL_DATA, b"ls\r"));
    s.dispatch(&{
        let mut w = PacketWriter::new();
        w.write_byte(SSH_MSG_CHANNEL_EXTENDED_DATA);
        w.write_u32(SERVER_CHANNEL);
        w.write_u32(1);
        w.write_string(b"not typed");
        w.as_slice().to_vec()
    });
    s.dispatch(&data(SSH_MSG_CHANNEL_EOF, b"")[..5]);
    assert_eq!(
        s.take_actions(),
        [ShellAction::Input(b"ls\r".to_vec()), ShellAction::EndInput]
    );
    let replies = s.dispatch(&data(SSH_MSG_CHANNEL_CLOSE, b"")[..5]);
    assert_eq!(replies[0][0], SSH_MSG_CHANNEL_CLOSE);
    assert_eq!(s.take_actions(), [ShellAction::Close]);
    assert_eq!(s.phase, SessionPhase::Closed);
}

#[test]
fn refused_requests_and_bounds() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    for refused in [
        #[cfg(not(feature = "dev-sshd-sftp"))]
        request(b"subsystem", true, |w| w.write_string(b"sftp")),
        request(b"subsystem", true, |w| w.write_string(b"netconf")),
        request(b"env", true, |w| {
            w.write_string(b"LANG");
            w.write_string(b"C");
        }),
        exec(""),
        exec(&"x".repeat(MAX_COMMAND + 1)),
    ] {
        assert_eq!(
            s.dispatch(&refused),
            [vec![SSH_MSG_CHANNEL_FAILURE, 0, 0, 0, 9]]
        );
    }
    assert!(s.take_actions().is_empty());
    s.dispatch(&exec("true"));
    s.take_actions();
    // One shell per channel; a second open is refused, the first stays.
    assert_eq!(
        s.dispatch(&exec("true")),
        [vec![SSH_MSG_CHANNEL_FAILURE, 0, 0, 0, 9]]
    );
    assert!(s.take_actions().is_empty());
    let mut w = PacketWriter::new();
    w.write_byte(SSH_MSG_CHANNEL_OPEN);
    w.write_string(b"session");
    w.write_u32(10);
    w.write_u32(100);
    w.write_u32(100);
    assert_eq!(s.dispatch(w.as_slice())[0][0], SSH_MSG_CHANNEL_OPEN_FAILURE);
    // A message for a channel number we never gave out is a protocol error.
    let mut stray = data(SSH_MSG_CHANNEL_DATA, b"x");
    stray[4] = 1;
    let replies = s.dispatch(&stray);
    assert_eq!(replies[0][0], crate::ssh_packet::SSH_MSG_DISCONNECT);
}

/// An `exec` without `pty-req` carries data: the reactor sends its input to the command's
/// stdin unchanged. After `pty-req` the input is keystrokes, as for `shell`.
#[test]
fn exec_input_is_stdin_data_unless_a_pty_was_requested() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    s.dispatch(&exec("cat"));
    assert!(matches!(
        s.take_actions()[..],
        [ShellAction::Start { pty: false, .. }]
    ));
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    s.dispatch(&pty_req(80, 24));
    s.dispatch(&exec("cat"));
    assert!(matches!(
        s.take_actions()[..],
        [ShellAction::Start { pty: true, .. }]
    ));
}

/// P5: the dev flavour takes an `exec` line longer than the launch argv (it reaches the
/// shell through `sh -s`); the default one refuses it.
#[test]
fn an_exec_line_longer_than_argv_needs_the_dev_flavour() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    let long = String::from("echo ") + &"y".repeat(ARGV_COMMAND);
    let replies = s.dispatch(&exec(&long));
    if cfg!(feature = "dev-sshd-sftp") {
        assert!(replies.is_empty());
        assert_eq!(
            s.take_actions(),
            [ShellAction::Start {
                command: Some(long),
                rows: DEFAULT_ROWS,
                cols: DEFAULT_COLS,
                pty: false,
            }]
        );
    } else {
        assert_eq!(replies, [vec![SSH_MSG_CHANNEL_FAILURE, 0, 0, 0, 9]]);
        assert!(s.take_actions().is_empty());
    }
    // An escape byte cannot travel as a paste: refused in every flavour.
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    let escaped = String::from("echo \u{1b}[1m") + &"y".repeat(ARGV_COMMAND);
    assert_eq!(
        s.dispatch(&exec(&escaped)),
        [vec![SSH_MSG_CHANNEL_FAILURE, 0, 0, 0, 9]]
    );
    assert!(s.take_actions().is_empty());
}

#[test]
fn output_waits_for_the_client_window_and_the_trailer_follows_it() {
    let mut s = active();
    open(&mut s, 10, 32768);
    s.dispatch(&exec("cat big"));
    s.take_actions();
    s.start_result(true);
    let (data, _) = split(&payloads(&s.queue_output(false, &[b'q'; 25])));
    assert_eq!(data, [(false, vec![b'q'; 10])]);
    assert_eq!(s.output_room(), OUTPUT_LIMIT - 15);
    // Exit while output is held: nothing but the window may release it.
    assert!(s.finish(Some(0)).is_empty());
    assert_eq!(s.phase, SessionPhase::ActiveSession);
    let mut w = PacketWriter::new();
    w.write_byte(SSH_MSG_CHANNEL_WINDOW_ADJUST);
    w.write_u32(SERVER_CHANNEL);
    w.write_u32(100);
    let replies = s.dispatch(w.as_slice());
    let (data, rest) = split(&replies);
    assert_eq!(data, [(false, vec![b'q'; 15])]);
    assert_eq!(
        rest,
        [
            SSH_MSG_CHANNEL_REQUEST,
            SSH_MSG_CHANNEL_EOF,
            SSH_MSG_CHANNEL_CLOSE
        ]
    );
    assert_eq!(exit_status(&replies[1]), Some(0));
}

#[test]
fn a_cancelled_shell_ends_with_exit_signal_and_inbound_data_tops_up_the_window() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    s.dispatch(&request(b"shell", false, |_| {}));
    s.take_actions();
    s.start_result(true);
    let chunk = vec![b'k'; 30_000];
    let mut adjusted = 0u64;
    for _ in 0..40 {
        for reply in s.dispatch(&data(SSH_MSG_CHANNEL_DATA, &chunk)) {
            assert_eq!(reply[0], SSH_MSG_CHANNEL_WINDOW_ADJUST);
            adjusted += u64::from(u32::from_be_bytes(reply[5..9].try_into().unwrap()));
        }
    }
    assert!(
        adjusted >= u64::from(WINDOW / 2),
        "the window is replenished"
    );
    assert!(adjusted <= 40 * 30_000);
    let trailer = payloads(&s.finish(None));
    let mut r = PacketReader::new(&trailer[0][5..]);
    assert_eq!(r.read_string(), Some(&b"exit-signal"[..]));
    r.read_bool();
    assert_eq!(r.read_string(), Some(&b"KILL"[..]));
}

/// `subsystem sftp` exists only with the dev feature; it starts the server and keeps
/// its bytes untranslated even after a `pty-req`.
#[test]
fn the_sftp_subsystem_is_a_dev_feature_with_raw_bytes() {
    let mut s = active();
    open(&mut s, 1 << 20, 32768);
    s.dispatch(&pty_req(80, 24));
    let replies = s.dispatch(&request(b"subsystem", true, |w| w.write_string(b"sftp")));
    if cfg!(feature = "dev-sshd-sftp") {
        assert!(replies.is_empty(), "reply waits for the start");
        assert_eq!(s.take_actions(), [ShellAction::StartSftp]);
        assert_eq!(
            payloads(&s.start_result(true))[0][0],
            SSH_MSG_CHANNEL_SUCCESS
        );
        s.dispatch(&data(SSH_MSG_CHANNEL_DATA, b"\0\0\0\x05\x01"));
        assert_eq!(
            s.take_actions(),
            [ShellAction::Input(b"\0\0\0\x05\x01".to_vec())]
        );
        let (data, _) = split(&payloads(&s.queue_output(false, b"a\nb")));
        assert_eq!(data[0].1, b"a\nb", "no onlcr on the sftp stream");
    } else {
        assert_eq!(replies, [vec![SSH_MSG_CHANNEL_FAILURE, 0, 0, 0, 9]]);
        assert!(s.take_actions().is_empty());
    }
}
