//! `/bin/python` (Monty, Tier 2 rust-std cell) on the RV64 image.
//!
//! Runs only when `CELLOS_EXPECT_PYTHON=1` announces a disk that carries python
//! (the default since `gen-disk-ci.sh` builds with `CELLOS_PYTHON=require`; a disk
//! built with `off` has none), so a local run on such a disk skips instead of failing.
//! One boot, the shell at `/`: `python -c`, a script written and run below the cwd,
//! a REPL session ended with Ctrl-D, and `/` refused without `--write`. Every
//! printed token is spelled differently in the typed command, so the shell's echo
//! can never satisfy a wait.

use std::path::PathBuf;
use vicell_integration_tests::{ci_guard, qemu_binary, skip_notice, QemuRunner};

const BOOT_TIMEOUT: u64 = 60;
/// A python run loads and verifies a ~8 MB ELF under TCG.
const RUN_TIMEOUT: u64 = 120;
const PROMPT: &str = "Cellos >";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("repo root resolves")
}

fn kernel_path() -> String {
    let kernel = repo_root().join("target/riscv64gc-unknown-none-elf/release/cellos-kernel");
    kernel.to_string_lossy().into_owned()
}

fn disk_path() -> String {
    repo_root().join("disk_v3.img").to_string_lossy().into_owned()
}

fn prerequisites_ok() -> bool {
    let qemu_ok = std::process::Command::new(qemu_binary()).arg("--version").output().is_ok();
    ci_guard(PathBuf::from(kernel_path()).exists() && PathBuf::from(disk_path()).exists() && qemu_ok)
}

/// Run one shell line; the serial it produced up to the next prompt.
fn run(qemu: &mut QemuRunner, line: &str) -> String {
    let checkpoint = qemu.output_checkpoint();
    qemu.send_line(line);
    qemu.wait_for_after(PROMPT, checkpoint, RUN_TIMEOUT)
        .unwrap_or_else(|e| panic!("`{line}` did not return to the shell: {e}\n{}", qemu.dump()));
    qemu.dump().get(checkpoint..).unwrap_or_default().to_string()
}

fn expect(output: &str, token: &str, case: &str) {
    assert!(output.contains(token), "{case}: `{token}` missing\n--- serial ---\n{output}");
}

#[test]
fn python_runs_as_a_shell_command() {
    if std::env::var_os("CELLOS_EXPECT_PYTHON").is_none() {
        skip_notice("image built without CELLOS_PYTHON; set CELLOS_EXPECT_PYTHON=1 for a python image");
        return;
    }
    if !prerequisites_ok() {
        return;
    }
    let mut qemu = QemuRunner::boot_with_fresh_disk(&kernel_path(), &disk_path());
    qemu.wait_for(PROMPT, BOOT_TIMEOUT)
        .unwrap_or_else(|e| panic!("shell not reached: {e}\n{}", qemu.dump()));
    std::thread::sleep(std::time::Duration::from_millis(500));

    let out = run(&mut qemu, "python -c \"print('rv'+str(6*7))\"; echo rc=$?");
    expect(&out, "admitted cell 'python'", "c-runs");
    expect(&out, "rv42", "c-runs");
    expect(&out, "rc=0", "c-runs");

    run(&mut qemu, "cd /tmp");
    let write = "python -c \"open('s.py','w').write('print(\\'scr\\'+str(6*7))')\"; echo rc=$?";
    expect(&run(&mut qemu, write), "rc=0", "script-write");
    let out = run(&mut qemu, "python s.py; echo rc=$?");
    expect(&out, "scr42", "script-run");
    expect(&out, "rc=0", "script-run");

    let checkpoint = qemu.output_checkpoint();
    qemu.send_line("python");
    qemu.wait_for_after(">>> ", checkpoint, RUN_TIMEOUT)
        .unwrap_or_else(|e| panic!("repl: no prompt: {e}\n{}", qemu.dump()));
    qemu.send_line("x = 6");
    qemu.send_line("print('re'+str(x*7))");
    qemu.wait_for_after("re42", checkpoint, 30)
        .unwrap_or_else(|e| panic!("repl: state not kept: {e}\n{}", qemu.dump()));
    let checkpoint = qemu.output_checkpoint();
    qemu.send_bytes(&[0x04]);
    qemu.wait_for_after(PROMPT, checkpoint, 30)
        .unwrap_or_else(|e| panic!("repl: Ctrl-D did not end python: {e}\n{}", qemu.dump()));
    expect(&run(&mut qemu, "echo rc=$?"), "rc=0", "repl-eof");

    run(&mut qemu, "cd /");
    let out = run(&mut qemu, "python -c \"open('/tmp/z.txt','w')\"; echo rc=$?");
    expect(&out, "rc=1", "root-read-only");

    let log = qemu.dump();
    assert!(!log.contains("KERNEL PANIC") && !log.contains("panicked at"), "fault\n{log}");
}
