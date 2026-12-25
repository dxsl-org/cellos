// SPDX-License-Identifier: Apache-2.0
//! Varlink-inspired C2C evolution E2E witness (x86_64 QEMU, host `cellbox c2c`
//! typed pipelines + `LocalPipe` upgrade + Tier-3 Linux guest `/run/cellos/c2c.sock`
//! + all 6 `Spec 25 AC-24` Slot-7 negative controls).
//!
//! Skips gracefully when the witness ISOs or QEMU are absent locally (hard-fails under `CI=`).
//! Scope ceiling: QEMU x86_64 (KVM/TCG) dev-preview evidence only; does not claim
//! physical Intel VMX/EPT hardware qualification (`CELL-CONTRACT-0024` P09).

use std::path::PathBuf;
use std::process::Command;
use vicell_integration_tests::qemu_binary_x86;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repo root resolves")
}

fn prerequisites_ok() -> bool {
    let root = repo_root();
    let host_iso = root.join("build/vicell-x86-c2c-varlink-host.iso");
    let guest_iso = root.join("build/vicell-x86-c2c-varlink-guest.iso");
    let isos_exist = host_iso.is_file() && guest_iso.is_file();
    let qemu_ok = Command::new(qemu_binary_x86())
        .arg("--version")
        .output()
        .is_ok();
    if !isos_exist {
        eprintln!(
            "SKIP c2c-varlink-x86: witness ISOs not built ({}, {})",
            host_iso.display(),
            guest_iso.display()
        );
        eprintln!("  Build with: python3 scripts/x86/qemu-c2c-varlink-smoke.py --build-only");
    }
    if !qemu_ok {
        eprintln!("SKIP c2c-varlink-x86: qemu-system-x86_64 not found");
    }
    vicell_integration_tests::ci_guard(isos_exist && qemu_ok)
}

#[test]
fn x86_cellbox_c2c_and_tier3_varlink_ac24_bridge_e2e() {
    if !prerequisites_ok() {
        return;
    }
    let root = repo_root();
    let script = root.join("scripts/x86/qemu-c2c-varlink-smoke.py");
    let out = Command::new("python3")
        .arg(&script)
        .arg("--skip-build")
        .current_dir(&root)
        .env("QEMU_X86_BIN", qemu_binary_x86())
        .output()
        .expect("spawn python3 qemu-c2c-varlink-smoke.py");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success()
            && stdout.contains("C2C_VARLINK_HOST_CELLBOX_LEG=PASS")
            && stdout.contains("C2C_VARLINK_TIER3_GUEST_LEG=PASS")
            && stdout.contains("C2C_VARLINK_X86_SMOKE=PASS"),
        "c2c-varlink-x86 smoke failed (status={:?})\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
        out.status
    );
}
