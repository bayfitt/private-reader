"""Non-KVM refusal tests for the disposable Hermit E2E harness."""

from __future__ import annotations

import contextlib
import io
import os
from pathlib import Path
import tempfile
import unittest

import run


def snapshot_tree(root: Path) -> tuple[Path, str]:
    snapshot = root / "snapshot"
    snapshot.mkdir(mode=0o700)
    manifest = snapshot / "manifest.bin"
    manifest.write_bytes(b"test-only catalog manifest")
    shard = snapshot / "shard-000001.rkyv"
    shard.write_bytes(b"test-only catalog shard")
    manifest.chmod(0o444)
    shard.chmod(0o444)
    snapshot.chmod(0o555)
    return snapshot, run.sha256(manifest)


class HarnessSafetyTests(unittest.TestCase):
    def test_missing_and_wrong_acknowledgement_are_refused(self) -> None:
        for value in ("", "yes", run.ACK.lower(), "I_CONFIRM_PRODUCTION"):
            with self.subTest(value=value), self.assertRaises(run.HarnessError):
                run.validate_ack(value)
        run.validate_ack(run.ACK)

    def test_cli_requires_acknowledgement(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            snapshot, pin = snapshot_tree(root)
            argv = [
                "--guest", str(root / "guest"),
                "--runner", str(root / "runner"),
                "--admin", str(root / "admin"),
                "--mint", str(root / "mint"),
                "--uhyve", str(root / "uhyve"),
                "--snapshot", str(snapshot),
                "--manifest-sha256", pin,
                "--result-dir", str(root / "result"),
            ]
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as error:
                run.parser().parse_args(argv)
            self.assertEqual(error.exception.code, 2)
            self.assertFalse((root / "result").exists())

    def test_existing_result_path_is_refused_without_modifying_it(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            result = root / "result"
            result.mkdir(mode=0o700)
            sentinel = result / "operator-data"
            sentinel.write_text("keep", encoding="utf-8")
            with self.assertRaisesRegex(run.HarnessError, "result directory must be new"):
                run.private_new_directory(result)
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "keep")

    def test_result_symlink_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            target = root / "target"
            target.mkdir(mode=0o700)
            link = root / "result-link"
            link.symlink_to(target, target_is_directory=True)
            with self.assertRaisesRegex(run.HarnessError, "result directory must be new"):
                run.private_new_directory(link)
            self.assertEqual(list(target.iterdir()), [])

    def test_writable_snapshot_manifest_and_shard_are_refused(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            snapshot, pin = snapshot_tree(root)
            (snapshot / "manifest.bin").chmod(0o644)
            with self.assertRaisesRegex(run.HarnessError, "snapshot entries must be read-only"):
                run.validate_snapshot(snapshot, pin)

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            snapshot, pin = snapshot_tree(root)
            (snapshot / "shard-000001.rkyv").chmod(0o644)
            with self.assertRaisesRegex(run.HarnessError, "snapshot entries must be read-only"):
                run.validate_snapshot(snapshot, pin)

    def test_writable_snapshot_directory_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            snapshot, pin = snapshot_tree(root)
            snapshot.chmod(0o755)
            with self.assertRaisesRegex(run.HarnessError, "snapshot directory must be read-only"):
                run.validate_snapshot(snapshot, pin)

    def test_symlinked_snapshot_directory_and_files_are_refused(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            snapshot, pin = snapshot_tree(root)
            link = root / "snapshot-link"
            link.symlink_to(snapshot, target_is_directory=True)
            with self.assertRaisesRegex(run.HarnessError, "snapshot directory must not be a symlink"):
                run.validate_snapshot(link, pin)

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            snapshot, pin = snapshot_tree(root)
            snapshot.chmod(0o700)
            manifest = snapshot / "manifest.bin"
            manifest.unlink()
            manifest.symlink_to(root / "outside.manifest")
            snapshot.chmod(0o555)
            with self.assertRaisesRegex(run.HarnessError, "snapshot manifest must not be a symlink"):
                run.validate_snapshot(snapshot, pin)

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            snapshot, pin = snapshot_tree(root)
            snapshot.chmod(0o700)
            shard = snapshot / "shard-000001.rkyv"
            shard.unlink()
            shard.symlink_to(root / "outside.rkyv")
            snapshot.chmod(0o555)
            with self.assertRaisesRegex(run.HarnessError, "snapshot entries must be regular files"):
                run.validate_snapshot(snapshot, pin)

    def test_malformed_manifest_pins_are_refused(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            snapshot, _pin = snapshot_tree(Path(temp))
            for pin in ("", "0" * 63, "0" * 65, "g" * 64, "A" * 64):
                with self.subTest(pin=pin), self.assertRaisesRegex(
                    run.HarnessError, "manifest SHA-256 must be 64 lowercase hexadecimal characters"
                ):
                    run.validate_snapshot(snapshot, pin)

    def test_mismatched_manifest_pin_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            snapshot, _pin = snapshot_tree(Path(temp))
            with self.assertRaisesRegex(run.HarnessError, "manifest digest does not match"):
                run.validate_snapshot(snapshot, "0" * 64)

    def test_harness_refuses_to_import_existing_state(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp)
            state = work / "state"
            state.mkdir(mode=0o700)
            registry = state / "reader"
            registry.mkdir(mode=0o700)
            sentinel = registry / "registry.postcard"
            sentinel.write_bytes(b"existing state must remain untouched")

            with self.assertRaisesRegex(run.HarnessError, "refusing existing/imported state"):
                run.fresh_state_root(work)
            self.assertEqual(sentinel.read_bytes(), b"existing state must remain untouched")
            self.assertFalse((state / "reader.slots").exists())

    def test_browser_invitation_is_private_and_has_only_the_expected_shape(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            invitation = Path(temp) / "browser-invite.code"
            invitation.write_text("browser-invite-" + "a" * 64 + "\n", encoding="ascii")
            invitation.chmod(0o600)
            self.assertEqual(run.read_private_browser_invite(invitation),
                             "browser-invite-" + "a" * 64)

            invitation.chmod(0o644)
            with self.assertRaisesRegex(run.HarnessError, "mode 0600"):
                run.read_private_browser_invite(invitation)

            invitation.chmod(0o600)
            invitation.write_text("not a browser invite\n", encoding="ascii")
            with self.assertRaisesRegex(run.HarnessError, "invalid format"):
                run.read_private_browser_invite(invitation)

    def test_browser_invitation_symlink_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            target = root / "target"
            target.write_text("browser-invite-" + "a" * 64, encoding="ascii")
            target.chmod(0o600)
            invitation = root / "browser-invite.code"
            invitation.symlink_to(target)
            with self.assertRaisesRegex(run.HarnessError, "must not be a symlink"):
                run.read_private_browser_invite(invitation)

    def test_cli_rejects_an_imported_state_argument(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            argv = [
                "--guest", str(root / "guest"),
                "--runner", str(root / "runner"),
                "--admin", str(root / "admin"),
                "--mint", str(root / "mint"),
                "--uhyve", str(root / "uhyve"),
                "--snapshot", str(root / "snapshot"),
                "--manifest-sha256", "0" * 64,
                "--result-dir", str(root / "result"),
                "--ack-lab", run.ACK,
                "--state-dir", str(root / "production-state"),
            ]
            output = io.StringIO()
            with contextlib.redirect_stderr(output), self.assertRaises(SystemExit) as error:
                run.parser().parse_args(argv)
            self.assertEqual(error.exception.code, 2)
            self.assertIn("unrecognized arguments: --state-dir", output.getvalue())
            self.assertFalse((root / "production-state").exists())
            self.assertFalse((root / "result").exists())

    def test_http_report_marks_browser_flow_passed_and_pdf_unrun(self) -> None:
        gates = {item["id"]: item["status"]
                 for item in run.result_gates(run.VERIFIED_HTTP_GATES)}
        for gate in run.VERIFIED_HTTP_GATES:
            self.assertEqual(gates[gate], "passed")
        for gate in (
            "browser-secure-cookie", "restart-recovery", "direct-wireguard-ipv4", "direct-wireguard-ipv6",
            "nostr-endpoint-recovery", "derp-fallback", "tor-onion-reachability",
            "pdf-rendering-parity", "android-enrollment", "android-emulator", "physical-arm64",
        ):
            with self.subTest(gate=gate):
                self.assertEqual(gates[gate], "not_run")
        self.assertEqual(
            run.unrun_gate_count(run.VERIFIED_HTTP_GATES),
            len(run.GATE_REASONS) - len(run.VERIFIED_HTTP_GATES),
        )


if __name__ == "__main__":
    unittest.main()
