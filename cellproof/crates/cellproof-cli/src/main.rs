// SPDX-License-Identifier: Apache-2.0 OR MIT
//! `cellproof` — Standalone 3-tier formal verification CLI, Rust `CPW1` worker daemon,
//! passphrase/SSH-signed `spec.lock`, and optional host-pinned MCP adapter (`--features mcp`).

#![forbid(unsafe_code)]

mod cmd_explain;
mod cmd_lock;
mod cmd_receipt;
mod cmd_scan;
mod cmd_verify;
mod daemon;
#[cfg(feature = "mcp")]
mod mcp;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "cellproof",
    version,
    about = "Formal verification CLI, CPW1 daemon, and Spec-Guard for Cellos, Haily, and AI Agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize `.agents/specs/` and `.cellproof/` scaffolding for a language.
    Init {
        /// Target language (`rust`, `python`, `c`, `cpp`, `zig`, `typescript`).
        lang: String,
        /// Target project directory (default: current directory).
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Generate an Ed25519 keypair encrypted with a human passphrase (Argon2id + AES-256-GCM).
    Keygen {
        /// Output path for the encrypted private key (keep outside the git repo!).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Output path for the hex public key to commit into the repo.
        #[arg(long, default_value = ".cellproof/maintainer.pub")]
        pubkey: PathBuf,
        /// Read passphrase from this environment variable (for tests/CI).
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Read passphrase from stdin line (for external password prompts/tests).
        #[arg(long)]
        passphrase_stdin: bool,
    },
    /// Lock one or more spec files into `spec.lock`, optionally signing with Ed25519 or SSH/FIDO2.
    LockSpec {
        /// Spec files to pin (`.spec.toml`, `.lean`, etc.).
        #[arg(required = true)]
        specs: Vec<PathBuf>,
        /// Output `spec.lock` path.
        #[arg(long, default_value = ".agents/specs/spec.lock")]
        out: PathBuf,
        /// Sign `spec.lock` cryptographically (Ed25519 encrypted key or `--ssh-key`).
        #[arg(long)]
        sign: bool,
        /// Path to passphrase-encrypted Ed25519 private key file.
        #[arg(long)]
        key: Option<PathBuf>,
        /// Sign via OpenSSH/FIDO2 (`ssh-keygen -Y sign -n cellproof-spec-lock`) using this key.
        #[arg(long)]
        ssh_key: Option<PathBuf>,
        /// Read key passphrase from this environment variable.
        #[arg(long)]
        passphrase_env: Option<String>,
        /// Read key passphrase from stdin.
        #[arg(long)]
        passphrase_stdin: bool,
    },
    /// Verify `spec.lock` signature and live spec SHA-256 hashes (fail-closed).
    VerifyLock {
        /// Path to `spec.lock`.
        lock: PathBuf,
        /// Trusted Ed25519 hex public key file (`.cellproof/maintainer.pub`).
        #[arg(long)]
        pubkey: Option<PathBuf>,
        /// Trusted OpenSSH `allowed_signers` file when verifying `ssh-keygen -Y` signatures.
        #[arg(long)]
        ssh_allowed_signers: Option<PathBuf>,
        /// Workspace root for resolving relative spec paths.
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Fast `< 1 ms` Anti-Cheat + Verifiable Subset scan (zero external solver required).
    Scan {
        /// Override language (`rust`, `c`, `cpp`, `zig`, `python`, `lean4`, `typescript`).
        #[arg(long)]
        lang: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Run full formal verification pipeline and optionally emit a `ProofReceipt` JSON.
    Verify {
        /// Source entry file (or ELF64 binary for `--lang x86-elf-v4`).
        entry: PathBuf,
        /// Human-authored specification file (`.spec.toml`).
        #[arg(long)]
        spec: PathBuf,
        /// Signed `spec.lock` file to enforce.
        #[arg(long)]
        lock: Option<PathBuf>,
        /// Trusted `.cellproof/maintainer.pub` file when verifying `--lock`.
        #[arg(long)]
        pubkey: Option<PathBuf>,
        /// Override language.
        #[arg(long)]
        lang: Option<String>,
        /// Target function or symbol name.
        #[arg(long = "fn")]
        function: Option<String>,
        /// Execution backend (`local`, `wsl`, `docker`).
        #[arg(long, default_value = "local")]
        runner: String,
        /// Refuse `WeakSpec` trivial postconditions (`ensures true` / constant-satisfiable).
        #[arg(long)]
        strict_spec: bool,
        /// Permit `PartialVerified` (`< 100%`) results with human-attested `residuals.toml`.
        #[arg(long)]
        allow_partial: bool,
        /// Write validated `ProofReceipt` JSON to this path when proved.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Generate concrete positive & boundary input witnesses for human review before locking a spec.
    ExplainSpec {
        spec: PathBuf,
        #[arg(long, default_value_t = 3)]
        count: usize,
        #[arg(long)]
        json: bool,
    },
    /// Inspect and verify freshness/assurance of a `ProofReceipt` JSON or `.note.cellproof` ELF.
    Receipt {
        target: PathBuf,
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        lock: Option<PathBuf>,
        #[arg(long)]
        pubkey: Option<PathBuf>,
        #[arg(long)]
        require: Option<String>,
        #[arg(long)]
        allow_partial: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run the Rust `CPW1` formal verification worker daemon (TCP and/or `--watch-dir`).
    Daemon {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 9477)]
        port: u16,
        /// Transport mode: `tcp`, `virtio-dir`, or `both`.
        #[arg(long, default_value = "tcp")]
        transport: String,
        #[arg(long)]
        watch_dir: Option<PathBuf>,
        /// HMAC-SHA256 signing key for `worker_sig_tag` (defaults to `CELLPROOF_WORKER_KEY`).
        #[arg(long)]
        worker_key: Option<String>,
        /// Handle one request/watch-dir pass and exit (for deterministic tests).
        #[arg(long)]
        once: bool,
    },
    /// Optional thin host-pinned stdio JSON-RPC MCP server (`--features mcp`).
    #[cfg(feature = "mcp")]
    Mcp {
        /// Project root pinned by the host (cannot be overridden by AI via JSON-RPC).
        #[arg(long)]
        project_root: PathBuf,
        /// Signed `spec.lock` pinned by the host.
        #[arg(long)]
        lock: PathBuf,
        /// Trusted `.cellproof/maintainer.pub` pinned by the host.
        #[arg(long)]
        pubkey: PathBuf,
        /// Enforce `--strict-spec` WeakSpec rejection (pinned by the host).
        #[arg(long, default_value_t = true)]
        strict_spec: bool,
    },
}

fn cmd_init(lang: &str, dir: &std::path::Path) -> ExitCode {
    let specs_dir = dir.join(".agents/specs");
    let cfg_dir = dir.join(".cellproof");
    if let Err(e) =
        std::fs::create_dir_all(&specs_dir).and_then(|_| std::fs::create_dir_all(&cfg_dir))
    {
        eprintln!("cellproof init: {e}");
        return ExitCode::from(1);
    }
    let sample_spec = specs_dir.join("example.spec.toml");
    if !sample_spec.exists() {
        let body = format!(
            "target = \"example\"\nlanguage = \"{lang}\"\nfunction = \"example_fn\"\nreturn_type = \"u64\"\nrequires = \"x <= 1000\"\nensures = \"result == x + 1\"\n\n[params]\nx = \"u64\"\n"
        );
        if let Err(e) = std::fs::write(&sample_spec, body) {
            eprintln!("cellproof init: {e}");
            return ExitCode::from(1);
        }
    }
    println!(
        "Initialized CellProof workspace in {} (language={lang}, sample spec={})",
        dir.display(),
        sample_spec.display()
    );
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Init { lang, dir } => cmd_init(&lang, &dir),
        Commands::Keygen {
            out,
            pubkey,
            passphrase_env,
            passphrase_stdin,
        } => cmd_lock::run_keygen(out, pubkey, passphrase_env, passphrase_stdin),
        Commands::LockSpec {
            specs,
            out,
            sign,
            key,
            ssh_key,
            passphrase_env,
            passphrase_stdin,
        } => cmd_lock::run_lock_spec(
            specs,
            out,
            sign,
            key,
            ssh_key,
            passphrase_env,
            passphrase_stdin,
        ),
        Commands::VerifyLock {
            lock,
            pubkey,
            ssh_allowed_signers,
            root,
            json,
        } => cmd_lock::run_verify_lock(
            &lock,
            pubkey.as_deref(),
            ssh_allowed_signers.as_deref(),
            &root,
            json,
        ),
        Commands::Scan { lang, json, files } => cmd_scan::run_scan(lang.as_deref(), json, &files),
        Commands::Verify {
            entry,
            spec,
            lock,
            pubkey,
            lang,
            function,
            runner,
            strict_spec,
            allow_partial,
            out,
            json,
        } => cmd_verify::run_verify(cmd_verify::VerifyCliOpts {
            entry,
            spec,
            lock,
            pubkey,
            lang,
            function,
            runner,
            strict_spec,
            allow_partial,
            out,
            json,
        }),
        Commands::ExplainSpec { spec, count, json } => cmd_explain::run_explain(&spec, count, json),
        Commands::Receipt {
            target,
            root,
            lock,
            pubkey,
            require,
            allow_partial,
            json,
        } => cmd_receipt::run_receipt(
            &target,
            &root,
            lock.as_deref(),
            pubkey.as_deref(),
            require.as_deref(),
            allow_partial,
            json,
        ),
        Commands::Daemon {
            host,
            port,
            transport,
            watch_dir,
            worker_key,
            once,
        } => daemon::run_daemon(daemon::DaemonOpts {
            host,
            port,
            transport,
            watch_dir,
            worker_key,
            once,
        }),
        #[cfg(feature = "mcp")]
        Commands::Mcp {
            project_root,
            lock,
            pubkey,
            strict_spec,
        } => mcp::run_mcp_stdio(mcp::McpPinnedConfig {
            project_root,
            lock,
            pubkey,
            strict_spec,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cellproof_core::receipt::{ObligationRecord, ProofReceipt};
    use cellproof_core::wire::{
        VerifyJobReply, VerifyJobRequest, VerifyLanguage, VerifyTargetTier, VerifyVerdict,
    };
    use cellproof_engine::freshness::{compute_closure_digest, sha256_file};
    use cellproof_engine::runner::MockRunner;

    #[test]
    fn keygen_lock_sign_verify_and_detect_single_byte_tamper_or_wrong_passphrase() {
        let tmp = tempfile::tempdir().unwrap();
        let key_path = tmp.path().join("signing.key.enc");
        let pub_path = tmp.path().join("maintainer.pub");
        let spec_path = tmp.path().join("demo.spec.toml");
        let lock_path = tmp.path().join("spec.lock");
        std::fs::write(
            &spec_path,
            "target = \"demo\"\nfunction = \"add\"\nrequires = \"a <= 10\"\nensures = \"result == a + 1\"\n[params]\na = \"u64\"\n",
        )
        .unwrap();

        // Encrypt + decrypt rejects wrong passphrase (defeating pty.fork() without human secret)
        let seed = [0x42u8; 32];
        let sk = ed25519_dalek::SigningKey::from_bytes(&seed);
        let pk = sk.verifying_key().to_bytes();
        let enc = cmd_lock::encrypt_signing_seed(&seed, &pk, "correct-horse-battery").unwrap();
        assert!(cmd_lock::decrypt_signing_seed(&enc, "wrong-passphrase").is_err());
        assert_eq!(
            cmd_lock::decrypt_signing_seed(&enc, "correct-horse-battery").unwrap(),
            seed
        );

        std::fs::write(&key_path, &enc).unwrap();
        std::fs::write(
            &pub_path,
            format!("{}\n", cellproof_core::receipt::hex_encode(&pk)),
        )
        .unwrap();

        // Sign spec.lock via encrypted key
        let signed = cellproof_core::spec_guard::SignedSpecLock::sign_ed25519(
            std::collections::BTreeMap::from([(
                String::from("demo.spec.toml"),
                sha256_file(&spec_path).unwrap(),
            )]),
            &sk,
        );
        std::fs::write(&lock_path, signed.format()).unwrap();

        assert!(cmd_lock::verify_lock_file(&lock_path, Some(&pub_path), None, tmp.path()).is_ok());

        // Single-byte tamper in spec.lock must fail with InvalidSpecLockSignature
        let raw = std::fs::read_to_string(&lock_path).unwrap();
        let tampered = raw.replacen("demo.spec.toml", "xemo.spec.toml", 1);
        std::fs::write(&lock_path, tampered).unwrap();
        let err =
            cmd_lock::verify_lock_file(&lock_path, Some(&pub_path), None, tmp.path()).unwrap_err();
        assert!(
            err.contains("InvalidSpecLockSignature"),
            "expected InvalidSpecLockSignature, got: {err}"
        );
    }

    #[test]
    fn explain_spec_produces_at_least_two_witnesses_and_flags_weak_spec() {
        let tmp = tempfile::tempdir().unwrap();
        let spec_path = tmp.path().join("s.spec.toml");
        std::fs::write(
            &spec_path,
            "function = \"clamp\"\nreturn_type = \"u64\"\nrequires = \"x <= 100 && cap <= 100\"\nensures = \"result >= 0\"\n[params]\nx = \"u64\"\ncap = \"u64\"\n",
        )
        .unwrap();
        let mock = MockRunner::new(Vec::<String>::new(), vec![]);
        let dto = cmd_explain::explain_spec_with_runner(&mock, &spec_path, 3).unwrap();
        assert!(
            dto.witnesses.len() >= 2,
            "expected >=2 witnesses, got {:?}",
            dto.witnesses
        );
        assert!(dto.weak_spec_verdict.contains("WeakSpec"));
    }

    #[test]
    fn daemon_watch_dir_rejects_rt03_build_rs_with_signed_reply() {
        let tmp = tempfile::tempdir().unwrap();
        let bundle = serde_json::json!({
            "entry_file": "src/lib.rs",
            "function": "f",
            "files": {
                "src/lib.rs": "pub fn f() -> u64 { 1 }",
                "build.rs": "fn main() { println!(\"pwned\"); }"
            }
        });
        let req = VerifyJobRequest {
            job_id: 99,
            language: VerifyLanguage::Rust,
            target_tier: VerifyTargetTier::L3Contract,
            allow_partial_manual: false,
            timeout_ms: 5000,
            spec_sha256: [0u8; 32],
            source_bundle_sha256: [0u8; 32],
            function: String::from("f"),
            bundle: serde_json::to_vec(&bundle).unwrap(),
        };
        std::fs::write(tmp.path().join("job1.req.cpw1"), req.encode().unwrap()).unwrap();

        let mock = MockRunner::new(Vec::<String>::new(), vec![]);
        let count = daemon::process_watch_dir_once(tmp.path(), &mock, b"test-key").unwrap();
        assert_eq!(count, 1);

        let rep_bytes = std::fs::read(tmp.path().join("job1.rep.cpw1")).unwrap();
        let rep = VerifyJobReply::decode(&rep_bytes).unwrap();
        assert_eq!(rep.job_id, 99);
        assert_eq!(rep.verdict, VerifyVerdict::SecurityRefused);
        assert!(rep.summary.contains("RT03_BUILD_SCRIPT"));
        assert_ne!(rep.worker_sig_tag, [0u8; 32]);
    }

    #[test]
    fn receipt_gate_rejects_partial_without_allow_partial() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.cpp");
        let spec = tmp.path().join("a.spec.toml");
        let rec = tmp.path().join("a.proof.json");
        std::fs::write(&src, "int f(int x) { return x; }\n").unwrap();
        std::fs::write(&spec, "function = \"f\"\n").unwrap();
        let (file_map, closure) = compute_closure_digest(tmp.path(), &[&src]).unwrap();
        let receipt = ProofReceipt {
            anticheat_passed: true,
            artifact_path: None,
            artifact_sha256: None,
            assurance_level: String::from("PartialVerified"),
            language: String::from("cpp"),
            obligations: vec![
                ObligationRecord {
                    detail: String::new(),
                    elapsed_ms: 1,
                    function: String::from("f"),
                    kind: String::from("vacuity_sat"),
                    obligation_id: String::from("f::vac"),
                    solver: String::from("ast"),
                    status: String::from("Proved"),
                },
                ObligationRecord {
                    detail: String::from("residual"),
                    elapsed_ms: 0,
                    function: String::from("f"),
                    kind: String::from("safety"),
                    obligation_id: String::from("f::res"),
                    solver: String::from("human"),
                    status: String::from("Residual"),
                },
            ],
            proved_count: 1,
            residual_assumptions: vec![cellproof_core::receipt::ResidualAssumption {
                approver: String::from("maintainer"),
                assumption_id: String::from("R1"),
                file: String::from("a.cpp"),
                line_end: 1,
                line_start: 1,
                reason: String::from("manual FFI boundary"),
            }],
            schema_version: 1,
            smt_seed: 42,
            source_closure_sha256: closure,
            source_files: file_map,
            spec_path: String::from("a.spec.toml"),
            spec_sha256: sha256_file(&spec).unwrap(),
            target_name: String::from("f"),
            total_count: 2,
            vacuity_passed: true,
            verified_ratio: 0.5,
            verifier_tool: String::from("lean4-manual"),
            verifier_version: String::from("4.37"),
        };
        std::fs::write(&rec, receipt.to_pretty_json().unwrap()).unwrap();

        // Without --allow-partial (as Stop/pre-commit hooks run), PartialVerified MUST fail!
        let err =
            cmd_receipt::check_receipt_target(&rec, tmp.path(), None, None, Some("V2"), false)
                .unwrap_err();
        assert!(err.contains("PartialNotAdmitted"));
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn mcp_exposes_only_four_tools_and_blocks_override_injection() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = mcp::McpPinnedConfig {
            project_root: tmp.path().to_path_buf(),
            lock: tmp.path().join("spec.lock"),
            pubkey: tmp.path().join("maintainer.pub"),
            strict_spec: true,
        };
        let list_resp = mcp::handle_mcp_request(
            &cfg,
            &serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .unwrap();
        let tools = list_resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            vec![
                "proof_scan",
                "proof_verify",
                "proof_check_receipt",
                "proof_explain_spec"
            ]
        );

        // Attempting to inject `allow_partial` or custom `pubkey` MUST be refused!
        let bad_call = mcp::handle_mcp_request(
            &cfg,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "proof_verify",
                    "arguments": {
                        "entry": "a.rs",
                        "spec": "a.spec.toml",
                        "allow_partial": true
                    }
                }
            }),
        )
        .unwrap();
        assert!(bad_call["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("SecurityRefused"));

        let bad_pubkey = mcp::handle_mcp_request(
            &cfg,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "proof_check_receipt",
                    "arguments": {
                        "target": "a.proof.json",
                        "pubkey": "/tmp/attacker.pub"
                    }
                }
            }),
        )
        .unwrap();
        assert!(bad_pubkey["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("SecurityRefused"));
    }
}
