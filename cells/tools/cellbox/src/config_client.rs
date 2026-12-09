use abi::caller_identity::CALLER_IDENTITY_LEN;
use alloc::boxed::Box;
use alloc::string::String;
use ostd::prelude::*;
use ostd::sync::Mutex;
use wire::config::ViConfig;
use wire::ipc::{ConfigRequest, ConfigResponse, IPC_BUF_SIZE};
use wire::proto::config::ConfigError;

/// 2 s: one in-memory Config lookup or store; the service answers each request once.
const CONFIG_CALL_TICKS: u64 = 200;

/// Client for the Config service.
///
/// Uses typed postcard IPC (`ConfigRequest` / `ConfigResponse`) matching the
/// config service v0.4 protocol (attested writes: a `Set` outside the caller's
/// Q right is answered `Err(ConfigError::Denied)`).  Resolves the live Config
/// endpoint via the Service Registry on each call, so it transparently
/// reconnects when the supervisor respawns Config.
///
/// `ViConfig` requires `Sync`; the response buffer is therefore a `Mutex`, which
/// supplies that bound as a checked fact rather than the hand-written
/// `unsafe impl Sync` this type used to carry.
pub struct ConfigClient {
    /// Scratch space for the reply of the `get()` currently in flight.
    resp_buf: Mutex<[u8; IPC_BUF_SIZE]>,
}

impl ConfigClient {
    pub fn new() -> Self {
        Self {
            resp_buf: Mutex::new([0u8; IPC_BUF_SIZE]),
        }
    }

    fn endpoint() -> Option<usize> {
        for _ in 0..8 {
            if let Some(tid) = ostd::service::provider_tid(abi::syscall::service::CONFIG) {
                return Some(tid);
            }
            ostd::task::yield_now();
        }
        None
    }
}

impl Default for ConfigClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ViConfig for ConfigClient {
    /// Fetch a value.
    ///
    /// Contract: the returned `&str` is **leaked** — it lives for the rest of the
    /// process. `ViConfig::get` hands back a borrow tied to `&self`, which cannot
    /// be produced from a locked buffer without laundering the lifetime through a
    /// raw pointer (what this used to do, unsoundly: the next `get()` overwrote
    /// the buffer a live `&str` still pointed at). Leaking is the honest way to
    /// satisfy the signature; callers must therefore not poll config in a loop.
    /// The shell currently never calls `get()`, so nothing leaks today — the fix
    /// is to change the trait to return `String`, which is a change to
    /// `libs/wire` and out of this crate's scope.
    fn get(&self, key: &str) -> ViResult<&str> {
        let sid = Self::endpoint().ok_or(ViError::IO)?;

        let mut req_buf = [0u8; IPC_BUF_SIZE];
        let req = ConfigRequest::Get(key);
        let mut resp_buf = self.resp_buf.lock();
        match ostd::ipc::service_call_typed_bounded::<_, ConfigResponse>(
            sid,
            &req,
            &mut req_buf,
            &mut resp_buf[..],
            CONFIG_CALL_TICKS,
        ) {
            Ok(ConfigResponse::Value(val)) => Ok(Box::leak(String::from(val).into_boxed_str())),
            Ok(ConfigResponse::NotFound) => Err(ViError::NotFound),
            _ => Err(ViError::IO),
        }
    }

    fn set(&mut self, key: &str, value: &str) -> ViResult<()> {
        let sid = Self::endpoint().ok_or(ViError::IO)?;

        let mut req_buf = [0u8; IPC_BUF_SIZE];
        let encoded = encode_set(key, value, &mut req_buf)?;

        let mut ack = [0u8; 64];
        let raw = ostd::ipc::call_bytes(sid, encoded, &mut ack, CONFIG_CALL_TICKS)
            .map_err(|_| ViError::IO)?;
        set_reply(raw)
    }
}

/// Encode a `Set`. service-config receives with an attested caller trailer in
/// the last `CALLER_IDENTITY_LEN` bytes of its `IPC_BUF_SIZE` buffer, so a
/// request reaching into that tail would be overwritten: refuse it here.
fn encode_set<'b>(key: &str, value: &str, buf: &'b mut [u8; IPC_BUF_SIZE]) -> ViResult<&'b [u8]> {
    let req = ConfigRequest::Set { key, value };
    let encoded = wire::ipc::encode(&req, &mut buf[..]).map_err(|_| ViError::InvalidArgument)?;
    if encoded.len() > IPC_BUF_SIZE - CALLER_IDENTITY_LEN {
        return Err(ViError::InvalidArgument);
    }
    Ok(encoded)
}

/// Map service-config's reply to a `Set`. Only the service decides admission;
/// [`ConfigError::Denied`] is a refusal, anything else unexpected is unavailability.
fn set_reply(raw: &[u8]) -> ViResult<()> {
    match wire::ipc::decode::<ConfigResponse>(raw) {
        Ok(ConfigResponse::Ok) => Ok(()),
        Ok(ConfigResponse::Err(code)) if code == ConfigError::Denied as u8 => {
            Err(ViError::PermissionDenied)
        }
        _ => Err(ViError::IO),
    }
}

/// `$?` and the stderr diagnostic for `export KEY=VALUE` given the Config
/// result (Phase 01 CP1 §4.3).
pub fn export_outcome(key: &str, result: ViResult<()>) -> (i32, Option<String>) {
    match result {
        Ok(()) => (0, None),
        // PATH is a system key (Config D-Q2); the shell's own `PATH` orders lookup.
        Err(ViError::PermissionDenied) if key == "PATH" => (
            1,
            Some(String::from(
                "export: PATH: permission denied (system key); set the shell variable instead: PATH=/bin:/data/bin:DIR",
            )),
        ),
        Err(ViError::PermissionDenied) => {
            (1, Some(alloc::format!("export: {key}: permission denied")))
        }
        Err(_) => (1, Some(alloc::format!("export: {key}: config unavailable"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(response: ConfigResponse<'_>) -> alloc::vec::Vec<u8> {
        let mut out = [0u8; 64];
        wire::ipc::encode(&response, &mut out)
            .expect("encodes")
            .to_vec()
    }

    #[test]
    fn set_reply_distinguishes_refusal_from_unavailability() {
        assert_eq!(set_reply(&reply(ConfigResponse::Ok)), Ok(()));
        assert_eq!(
            set_reply(&reply(ConfigResponse::Err(ConfigError::Denied as u8))),
            Err(ViError::PermissionDenied)
        );
        for other in [
            ConfigResponse::Err(ConfigError::Malformed as u8),
            ConfigResponse::NotFound,
            ConfigResponse::Value("x"),
        ] {
            assert_eq!(set_reply(&reply(other)), Err(ViError::IO));
        }
        assert_eq!(set_reply(&[]), Err(ViError::IO));
    }

    #[test]
    fn export_outcome_reports_status_and_message() {
        assert_eq!(export_outcome("P01Q_OK", Ok(())), (0, None));
        assert_eq!(
            export_outcome("OS", Err(ViError::PermissionDenied)),
            (1, Some(String::from("export: OS: permission denied")))
        );
        let (status, message) = export_outcome("PATH", Err(ViError::PermissionDenied));
        assert_eq!(status, 1);
        assert!(
            message.is_some_and(|m| m.starts_with("export: PATH: permission denied")
                && m.contains("PATH=/bin:/data/bin:DIR"))
        );
        assert_eq!(
            export_outcome("K", Err(ViError::IO)),
            (1, Some(String::from("export: K: config unavailable")))
        );
    }

    #[test]
    fn set_never_reaches_the_attested_tail() {
        let mut buf = [0u8; IPC_BUF_SIZE];
        assert!(encode_set("K", "v", &mut buf).is_ok());
        let long = "v".repeat(IPC_BUF_SIZE - CALLER_IDENTITY_LEN);
        assert_eq!(
            encode_set("K", &long, &mut buf),
            Err(ViError::InvalidArgument)
        );
    }
}
