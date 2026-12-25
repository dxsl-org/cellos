// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Passphrase-encrypted Ed25519 (Argon2id + AES-256-GCM + `zeroize`) and OpenSSH/FIDO2
//! (`ssh-keygen -Y sign`) `spec.lock` signing & fail-closed verification.
//!
//! Deliberately avoids auto-unlocked same-UID OS Keyrings and `/dev/tty` `y/n` prompts alone
//! (which a `bash`-capable AI agent on the same UID can bypass via `pty.fork()` or keyring reads).

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::Argon2;
use cellproof_core::receipt::{hex_decode_exact, hex_encode, sha256_hex};
use cellproof_core::spec_guard::{format_lock_entries, parse_lock_entries, SignedSpecLock};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

#[derive(Serialize, Deserialize)]
struct EncryptedKeyFile {
    version: u32,
    kdf: String,
    cipher: String,
    salt_hex: String,
    nonce_hex: String,
    ciphertext_hex: String,
    pubkey_hex: String,
}

fn default_key_path() -> PathBuf {
    let base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(".config")
        .join("cellproof")
        .join("signing.key.enc")
}

fn fill_random(buf: &mut [u8]) -> Result<(), String> {
    getrandom::fill(buf).map_err(|e| format!("CSPRNG error: {e}"))
}

fn derive_aes_key(passphrase: &str, salt: &[u8; 16]) -> Result<[u8; 32], String> {
    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| format!("Argon2id derivation failed: {e}"))?;
    Ok(key)
}

pub fn encrypt_signing_seed(
    seed: &[u8; 32],
    pubkey: &[u8; 32],
    passphrase: &str,
) -> Result<String, String> {
    if passphrase.len() < 8 {
        return Err(String::from("passphrase must be at least 8 characters"));
    }
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    fill_random(&mut salt)?;
    fill_random(&mut nonce_bytes)?;

    let mut aes_key = derive_aes_key(passphrase, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&aes_key).map_err(|e| format!("cipher init: {e}"))?;
    let nonce = Nonce::from(nonce_bytes);
    let ct = cipher
        .encrypt(&nonce, seed.as_ref())
        .map_err(|_| String::from("AES-256-GCM encryption failed"))?;
    aes_key.zeroize();

    let doc = EncryptedKeyFile {
        version: 1,
        kdf: String::from("argon2id"),
        cipher: String::from("aes-256-gcm"),
        salt_hex: hex_encode(&salt),
        nonce_hex: hex_encode(&nonce_bytes),
        ciphertext_hex: hex_encode(&ct),
        pubkey_hex: hex_encode(pubkey),
    };
    serde_json::to_string_pretty(&doc).map_err(|e| format!("JSON encode error: {e}"))
}

pub fn decrypt_signing_seed(key_json: &str, passphrase: &str) -> Result<[u8; 32], String> {
    let doc: EncryptedKeyFile =
        serde_json::from_str(key_json).map_err(|e| format!("malformed encrypted keyfile: {e}"))?;
    if doc.version != 1 {
        return Err(format!("unsupported encrypted key version {}", doc.version));
    }
    let salt = hex_decode_exact::<16>(&doc.salt_hex).map_err(|e| e.to_string())?;
    let nonce_bytes = hex_decode_exact::<12>(&doc.nonce_hex).map_err(|e| e.to_string())?;
    let ct = decode_hex_vec(&doc.ciphertext_hex)?;

    let mut aes_key = derive_aes_key(passphrase, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&aes_key).map_err(|e| format!("cipher init: {e}"))?;
    let nonce = Nonce::from(nonce_bytes);
    let pt = cipher
        .decrypt(&nonce, ct.as_ref())
        .map_err(|_| String::from("invalid passphrase or corrupted signing keyfile"))?;
    aes_key.zeroize();
    if pt.len() != 32 {
        return Err(String::from("decrypted signing seed length != 32"));
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&pt);
    Ok(seed)
}

fn decode_hex_vec(hex: &str) -> Result<Vec<u8>, String> {
    if !hex.len().is_multiple_of(2) {
        return Err(String::from("odd-length hex string"));
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let b = hex.as_bytes();
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char)
            .to_digit(16)
            .ok_or_else(|| String::from("bad hex digit"))? as u8;
        let lo = (b[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| String::from("bad hex digit"))? as u8;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn read_passphrase(
    prompt: &str,
    passphrase_env: Option<&str>,
    passphrase_stdin: bool,
) -> Result<String, String> {
    if let Some(var) = passphrase_env {
        return std::env::var(var).map_err(|_| format!("passphrase env var '{var}' is not set"));
    }
    if passphrase_stdin {
        let mut line = String::new();
        io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("stdin read failed: {e}"))?;
        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
        if trimmed.is_empty() {
            return Err(String::from("empty passphrase on stdin"));
        }
        return Ok(trimmed);
    }
    // Interactive human terminal prompt (disabling echo safely via `stty` on Unix without unsafe/libc).
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    #[cfg(unix)]
    let _stty_guard = SttyNoEcho::enter();
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("terminal read failed: {e}"))?;
    eprintln!();
    let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
    if trimmed.is_empty() {
        return Err(String::from("empty passphrase refused"));
    }
    Ok(trimmed)
}

#[cfg(unix)]
struct SttyNoEcho(bool);

#[cfg(unix)]
impl SttyNoEcho {
    fn enter() -> Self {
        let ok = Command::new("stty")
            .arg("-echo")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        Self(ok)
    }
}

#[cfg(unix)]
impl Drop for SttyNoEcho {
    fn drop(&mut self) {
        if self.0 {
            let _ = Command::new("stty").arg("echo").status();
        }
    }
}

fn write_private_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("write {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn run_keygen(
    out: Option<PathBuf>,
    pubkey_path: PathBuf,
    passphrase_env: Option<String>,
    passphrase_stdin: bool,
) -> ExitCode {
    let key_out = out.unwrap_or_else(default_key_path);
    let mut pass = match read_passphrase(
        "Enter new CellProof signing key passphrase (min 8 chars): ",
        passphrase_env.as_deref(),
        passphrase_stdin,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cellproof keygen: {e}");
            return ExitCode::from(1);
        }
    };
    let mut seed = [0u8; 32];
    if let Err(e) = fill_random(&mut seed) {
        pass.zeroize();
        eprintln!("cellproof keygen: {e}");
        return ExitCode::from(1);
    }
    let sk = SigningKey::from_bytes(&seed);
    let pk = sk.verifying_key().to_bytes();
    let enc = match encrypt_signing_seed(&seed, &pk, &pass) {
        Ok(s) => s,
        Err(e) => {
            seed.zeroize();
            pass.zeroize();
            eprintln!("cellproof keygen: {e}");
            return ExitCode::from(1);
        }
    };
    seed.zeroize();
    pass.zeroize();

    if let Err(e) = write_private_file(&key_out, &enc) {
        eprintln!("cellproof keygen: {e}");
        return ExitCode::from(1);
    }
    if let Some(parent) = pubkey_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&pubkey_path, format!("{}\n", hex_encode(&pk))) {
        eprintln!("cellproof keygen: write pubkey: {e}");
        return ExitCode::from(1);
    }
    println!(
        "Generated encrypted Ed25519 key: {}\nCommitted public key: {}",
        key_out.display(),
        pubkey_path.display()
    );
    ExitCode::SUCCESS
}

pub fn run_lock_spec(
    specs: Vec<PathBuf>,
    out: PathBuf,
    sign: bool,
    key_path: Option<PathBuf>,
    ssh_key: Option<PathBuf>,
    passphrase_env: Option<String>,
    passphrase_stdin: bool,
) -> ExitCode {
    let mut entries = BTreeMap::new();
    for sp in &specs {
        let bytes = match std::fs::read(sp) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("cellproof lock-spec: cannot read {}: {e}", sp.display());
                return ExitCode::from(1);
            }
        };
        let norm = sp.to_string_lossy().replace('\\', "/");
        entries.insert(norm, sha256_hex(&bytes));
    }

    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }

    if let Some(ssh_k) = ssh_key {
        let body = format_lock_entries(&entries);
        if let Err(e) = std::fs::write(&out, &body) {
            eprintln!("cellproof lock-spec: {e}");
            return ExitCode::from(1);
        }
        let status = Command::new("ssh-keygen")
            .args([
                "-Y",
                "sign",
                "-f",
                &ssh_k.to_string_lossy(),
                "-n",
                "cellproof-spec-lock",
                &out.to_string_lossy(),
            ])
            .status();
        match status {
            Ok(st) if st.success() => {
                println!(
                    "Locked & SSH-signed {} spec(s) -> {} (+ {}.sig)",
                    entries.len(),
                    out.display(),
                    out.display()
                );
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("cellproof lock-spec: ssh-keygen -Y sign failed");
                return ExitCode::from(1);
            }
        }
    }

    if sign {
        let kp = key_path.unwrap_or_else(default_key_path);
        let key_json = match std::fs::read_to_string(&kp) {
            Ok(s) => s,
            Err(e) => {
                eprintln!(
                    "cellproof lock-spec: cannot read encrypted key {} (run `cellproof keygen` first): {e}",
                    kp.display()
                );
                return ExitCode::from(1);
            }
        };
        let mut pass = match read_passphrase(
            "Enter CellProof signing key passphrase: ",
            passphrase_env.as_deref(),
            passphrase_stdin,
        ) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("cellproof lock-spec: {e}");
                return ExitCode::from(1);
            }
        };
        let mut seed = match decrypt_signing_seed(&key_json, &pass) {
            Ok(s) => s,
            Err(e) => {
                pass.zeroize();
                eprintln!("cellproof lock-spec: {e}");
                return ExitCode::from(1);
            }
        };
        pass.zeroize();
        let sk = SigningKey::from_bytes(&seed);
        seed.zeroize();
        let signed = SignedSpecLock::sign_ed25519(entries, &sk);
        if let Err(e) = std::fs::write(&out, signed.format()) {
            eprintln!("cellproof lock-spec: write failed: {e}");
            return ExitCode::from(1);
        }
        println!("Locked & Ed25519-signed -> {}", out.display());
        return ExitCode::SUCCESS;
    }

    let body = format_lock_entries(&entries);
    if let Err(e) = std::fs::write(&out, body) {
        eprintln!("cellproof lock-spec: {e}");
        return ExitCode::from(1);
    }
    println!(
        "Locked {} spec(s) (unsigned) -> {}",
        entries.len(),
        out.display()
    );
    ExitCode::SUCCESS
}

/// Fail-closed verification of `spec.lock` signature (Ed25519 or OpenSSH) and live disk digests.
pub fn verify_lock_file(
    lock_path: &Path,
    pubkey_path: Option<&Path>,
    ssh_allowed_signers: Option<&Path>,
    root: &Path,
) -> Result<BTreeMap<String, String>, String> {
    let text = std::fs::read_to_string(lock_path)
        .map_err(|e| format!("MissingSpecLock: cannot read {}: {e}", lock_path.display()))?;

    if let Some(allowed) = ssh_allowed_signers {
        let sig_file = PathBuf::from(format!("{}.sig", lock_path.display()));
        if !sig_file.is_file() {
            return Err(format!(
                "InvalidSpecLockSignature: missing SSH signature {}",
                sig_file.display()
            ));
        }
        let st = Command::new("ssh-keygen")
            .args([
                "-Y",
                "verify",
                "-f",
                &allowed.to_string_lossy(),
                "-I",
                "cellproof-maintainer",
                "-n",
                "cellproof-spec-lock",
                "-s",
                &sig_file.to_string_lossy(),
            ])
            .stdin(std::fs::File::open(lock_path).map_err(|e| e.to_string())?)
            .status()
            .map_err(|e| format!("ssh-keygen verify spawn failed: {e}"))?;
        if !st.success() {
            return Err(String::from(
                "InvalidSpecLockSignature: OpenSSH signature rejected",
            ));
        }
    } else if let Some(pk_path) = pubkey_path {
        let pk_hex = std::fs::read_to_string(pk_path)
            .map_err(|e| format!("MissingPubKey: cannot read {}: {e}", pk_path.display()))?;
        let pk =
            hex_decode_exact::<32>(pk_hex.trim()).map_err(|e| format!("InvalidPubKey: {e}"))?;
        let parsed =
            SignedSpecLock::parse(&text).map_err(|e| format!("MalformedSpecLock: {e:?}"))?;
        parsed
            .verify_ed25519(&pk)
            .map_err(|_| String::from("SecurityRefused: InvalidSpecLockSignature"))?;
    }

    let entries = parse_lock_entries(&text).map_err(|e| format!("MalformedSpecLock: {e:?}"))?;
    for (rel_path, expected_sha) in &entries {
        let candidate = Path::new(rel_path);
        let full = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            root.join(candidate)
        };
        let bytes = std::fs::read(&full)
            .map_err(|_| format!("MissingSpec: locked spec file missing: {rel_path}"))?;
        let live_sha = sha256_hex(&bytes);
        if &live_sha != expected_sha {
            return Err(format!(
                "StaleSpec: {rel_path} SHA-256 drifted (expected {expected_sha}, got {live_sha})"
            ));
        }
    }
    Ok(entries)
}

pub fn run_verify_lock(
    lock_path: &Path,
    pubkey_path: Option<&Path>,
    ssh_allowed_signers: Option<&Path>,
    root: &Path,
    as_json: bool,
) -> ExitCode {
    match verify_lock_file(lock_path, pubkey_path, ssh_allowed_signers, root) {
        Ok(entries) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true,
                        "entries": entries,
                    }))
                    .unwrap()
                );
            } else {
                println!(
                    "cellproof verify-lock: OK ({} spec(s) verified)",
                    entries.len()
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": false,
                        "error": err,
                    }))
                    .unwrap()
                );
            } else {
                eprintln!("cellproof verify-lock: {err}");
            }
            ExitCode::from(1)
        }
    }
}
