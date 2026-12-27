"""Regression tests for production-review qualification bypasses."""

from __future__ import annotations

import copy
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))
from app_tier_acceptance import baseline_ref, public_api, source, validator
from app_tier_acceptance.checks import canonical_digest
from fixtures import append_event, refresh_event
import test_acceptance_ledger as acceptance


class ReviewRegressionTests(unittest.TestCase):
    """Qualification must remain closed under each reviewed adversarial input."""

    def fixture(self, full_matrix: bool = True):
        """Return the shared real-Git future fixture."""
        return acceptance.LedgerTests("run").future(full_matrix)

    def test_public_api_resolves_explicit_module_paths(self) -> None:
        # `window_lifecycle.rs` declares its tests with `#[path = "window_lifecycle_tests.rs"]`.
        root = Path(__file__).resolve().parents[2]
        if not public_api.gui_present(root):
            self.skipTest("gui/ submodule not checked out")
        self.assertIn(
            "gui/libs/lipos-cellos/src/window_lifecycle_tests.rs", public_api.paths(root)
        )

    def test_public_api_without_the_gui_submodule_is_the_core_surface(self) -> None:
        root = Path(tempfile.mkdtemp())
        for name in public_api.ROOTS:
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("")
        self.assertEqual(public_api._discover_paths(root), set(public_api.ROOTS))
        for name in public_api.GUI_ROOTS:
            (root / name).unlink()
        # A partly present gui/ is checked in full: a missing lipos-cellos file still fails.
        (root / "gui/libs/lipos-cellos/stray.rs").write_text("")
        with self.assertRaisesRegex(ValueError, "public SDK source is missing"):
            public_api._discover_paths(root)
        shutil.rmtree(root / "gui")
        (root / "gui").mkdir()  # an uninitialised submodule is an empty directory
        # Not registered in .gitmodules: gui/ is a plain tree and is required.
        with self.assertRaisesRegex(ValueError, "public SDK source is missing"):
            public_api._discover_paths(root)
        (root / ".gitmodules").write_text('[submodule "gui"]\n\tpath = gui\n\turl = ../cellos-gui.git\n')
        self.assertEqual(public_api._discover_paths(root),
                         set(public_api.ROOTS) - set(public_api.GUI_ROOTS))

    def test_committed_sources_read_gui_through_the_gitlink(self) -> None:
        inner = Path(tempfile.mkdtemp())
        self.git(inner, "init")
        (inner / "lib.rs").write_text("inner\n")
        self.git(inner, "add", ".")
        self.git(inner, "-c", "user.email=a@b", "-c", "user.name=test", "commit", "-m", "gui")
        link = self.git(inner, "rev-parse", "HEAD").strip()
        (inner / "lib.rs").write_text("worktree edit\n")
        root = Path(tempfile.mkdtemp())
        self.git(root, "init")
        (root / "core.rs").write_text("core\n")
        self.git(root, "add", "core.rs")
        self.git(root, "update-index", "--add", "--cacheinfo", f"160000,{link},gui")
        self.git(root, "-c", "user.email=a@b", "-c", "user.name=test", "commit", "-m", "core")
        shutil.copytree(inner, root / "gui")
        revision = self.git(root, "rev-parse", "HEAD").strip()
        committed = public_api._committed_sources(root, revision, {"core.rs", "gui/lib.rs"})
        self.assertEqual(committed, {"core.rs": b"core\n", "gui/lib.rs": b"inner\n"})
        with self.assertRaisesRegex(ValueError, "incomplete"):
            public_api._committed_sources(root, revision, {"gui/missing.rs"})

    def test_committed_sources_use_raw_blobs_and_reject_git_options(self) -> None:
        root = Path(tempfile.mkdtemp())
        self.git(root, "init")
        (root / ".gitattributes").write_text("source.txt export-subst\n")
        (root / "source.txt").write_text("$Format:%H$\n")
        self.git(root, "add", ".")
        self.git(
            root,
            "-c",
            "user.email=a@b",
            "-c",
            "user.name=test",
            "commit",
            "-m",
            "seed",
        )
        revision = self.git(root, "rev-parse", "HEAD").strip()
        (root / "source.txt").write_text(f"{revision}\n")
        committed = public_api._committed_sources(root, revision, {"source.txt"})
        self.assertEqual(committed["source.txt"], b"$Format:%H$\n")
        with self.assertRaisesRegex(ValueError, "revision is invalid"):
            public_api._committed_sources(root, "--remote=https://example.invalid", {"source.txt"})

    def test_clean_cohort_requires_resolvable_git_identity(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        evidence = data["rows"][0]["cells"][0]["evidence"][0]
        evidence.update(dirty=False, dirty_bundle=None, revision="f" * 40, base_tree="e" * 40)
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_witness_semantics_are_required(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        data["rows"][0]["cells"][0]["evidence"][0]["witnesses"][0]["command"] = ""
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_witness_denominator_and_runner_must_agree(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        witness = data["rows"][0]["cells"][0]["evidence"][0]["witnesses"][1]
        witness["details"]["target"] = "x86_64-unknown-none"
        witness["runner"] = witness["owner"]
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_contract_document_cannot_replace_public_sdk_sources(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        (root / "libs/ostd/src/lib.rs").unlink()
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)
        if not public_api.gui_present(Path(__file__).resolve().parents[2]):
            return  # the Lipos half needs the gui/ submodule
        root, data, baseline, baseline_root = self.fixture()
        (root / "gui/libs/lipos-cellos/src/lib.rs").unlink()
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)
        root, data, baseline, baseline_root = self.fixture()
        (root / "gui/libs/lipos-cellos/Cargo.toml").unlink()
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_blocker_resolution_requires_related_event(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        data["blockers"][0]["resolution"]["event_id"] = "missing"
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_security_negative_requires_typed_witness(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        data["security_negatives"][0]["witness"]["command"] = ""
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_complete_tuple_enums_are_required(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        data["claims"][0]["tuple"]["ipc"] = "anything"
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_event_must_bind_every_state_delta(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        data["subjects"][0]["host_vmm"] = "rewritten"
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW, baseline, root, baseline_root)

    def test_one_usable_cell_cannot_qualify_a_blocked_matrix(self) -> None:
        root, current, baseline, baseline_root = self.fixture(full_matrix=False)
        self.assertEqual(validator.validate(current, acceptance.NOW, baseline, root, baseline_root), "NOT_COMPLETE")
        prior = copy.deepcopy(current)
        for phase in range(2, 9):
            states = ("VERIFIED", "LEDGER_RECORDED") if phase == 2 else ("IMPLEMENTED", "VERIFIED", "LEDGER_RECORDED")
            for status in states:
                current["phase_lifecycle"][phase - 1]["status"] = status
                append_event(current, prior, phase, status, canonical_digest)
                self.assertEqual(validator.validate(current, acceptance.NOW, prior, root, root), "NOT_COMPLETE")
                prior = copy.deepcopy(current)

    def test_seed_rejects_missing_spec22_case_and_applicability_drift(self) -> None:
        data = copy.deepcopy(acceptance.SEED)
        data["security_negatives"].pop()
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW)

    def test_spec22_records_must_be_unique_even_when_blocked_or_passing(self) -> None:
        for status in ("BLOCKED", "PASS"):
            data = copy.deepcopy(acceptance.SEED)
            duplicate = copy.deepcopy(data["security_negatives"][0])
            duplicate["status"] = status
            data["security_negatives"].append(duplicate)
            refresh_event(data, canonical_digest)
            with self.assertRaises(ValueError):
                validator.validate(data, acceptance.NOW)

    def test_dispatch_baseline_uses_latest_ledger_transition_parent(self) -> None:
        root = Path(tempfile.mkdtemp())
        self.git(root, "init")
        self.commit(root, "docs/app-tier-acceptance-ledger.json", "seed", "seed")
        seed = self.git(root, "rev-parse", "HEAD").strip()
        self.commit(root, "docs/app-tier-acceptance-ledger.json", "transition", "transition")
        transition = self.git(root, "rev-parse", "HEAD").strip()
        self.commit(root, "README", "unrelated one", "unrelated-one")
        self.commit(root, "notes", "unrelated two", "unrelated-two")
        previous = Path.cwd()
        try:
            os.chdir(root)
            self.assertEqual(baseline_ref.dispatch_baseline("main", "main"), seed)
            self.assertEqual(baseline_ref.trusted_snapshot("HEAD"), transition)
        finally:
            os.chdir(previous)

    def test_supplied_identical_seed_validates_and_rewrites_reject(self) -> None:
        seed = copy.deepcopy(acceptance.SEED)
        self.assertEqual(validator.validate(seed, acceptance.NOW, copy.deepcopy(seed)), "NOT_COMPLETE")
        rewritten = copy.deepcopy(seed)
        rewritten["blockers"][0]["scope"] = "rewritten"
        refresh_event(rewritten, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(rewritten, acceptance.NOW, seed)

    def test_matrix_cell_identity_is_ordered_and_complete(self) -> None:
        for change in (
            lambda cells: cells.__setitem__(0, dict(cells[0], id="C2-FDN/renamed")),
            lambda cells: cells.reverse(),
            lambda cells: cells.pop(),
        ):
            data = copy.deepcopy(acceptance.SEED)
            change(data["rows"][0]["cells"])
            refresh_event(data, canonical_digest)
            with self.assertRaises(ValueError):
                validator.validate(data, acceptance.NOW)

    def test_canonical_denominator_rejects_every_field_drift(self) -> None:
        root, data, baseline, baseline_root = self.fixture()
        for field in ("compiler", "target", "language", "cfg", "rustflags", "feature_selection", "cargo_features", "cargo_profile", "runtime_profile"):
            changed = copy.deepcopy(data)
            cohort = changed["rows"][0]["cells"][0]["evidence"][0]
            cohort["denominator"][field] = "drift"
            compile_witness = next(item for item in cohort["witnesses"] if item["class"] == "compile")
            compile_witness["details"][field] = "drift"
            refresh_event(changed, canonical_digest)
            with self.assertRaises(ValueError):
                validator.validate(changed, acceptance.NOW, baseline, root, baseline_root)
        changed = copy.deepcopy(data)
        cohort = changed["rows"][0]["cells"][0]["evidence"][0]
        claim_value = next(item for item in changed["claims"] if item["id"] == cohort["claim_id"])
        claim_value["tuple"]["tier"] = "T2"
        cohort["tuple"]["tier"] = "T2"
        next(item for item in cohort["witnesses"] if item["class"] == "tier")["details"]["tier"] = "T2"
        refresh_event(changed, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(changed, acceptance.NOW, baseline, root, baseline_root)
        self.assertEqual(len(set(source.applicability("C2-FDN", "C2-FDN/rust-no-std")["build_denominators"])), 96)

    @staticmethod
    def git(root: Path, *args: str) -> str:
        return subprocess.run(["git", *args], cwd=root, check=True, capture_output=True, text=True).stdout

    def commit(self, root: Path, path: str, body: str, message: str) -> None:
        target = root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(body)
        self.git(root, "add", path)
        self.git(root, "-c", "user.email=test@example.invalid", "-c", "user.name=test", "commit", "-m", message)
        data = copy.deepcopy(acceptance.SEED)
        data["rows"][0]["cells"][0]["applicability"] = {"architectures": ["x86_64"], "environments": ["kvm"]}
        refresh_event(data, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(data, acceptance.NOW)

    def test_events_must_increase_and_pass_claims_must_project(self) -> None:
        root, current, baseline, baseline_root = self.fixture()
        current["events"][-1]["recorded_at"] = baseline["events"][-1]["recorded_at"]
        refresh_event(current, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(current, acceptance.NOW, baseline, root, baseline_root)
        root, current, baseline, baseline_root = self.fixture()
        current["claims"][0]["id"] = "unreferenced-pass"
        refresh_event(current, canonical_digest)
        with self.assertRaises(ValueError):
            validator.validate(current, acceptance.NOW, baseline, root, baseline_root)
