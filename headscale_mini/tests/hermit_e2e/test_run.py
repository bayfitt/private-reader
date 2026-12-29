"""Non-KVM refusal tests for the disposable Hermit E2E harness."""

from __future__ import annotations

import contextlib
import io
import ipaddress
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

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
    def test_guest_startup_keeps_manifest_pin_before_explicit_cookie_argument(self) -> None:
        if os.geteuid() != 0 or not os.access("/dev/kvm", os.R_OK | os.W_OK):
            self.skipTest("safe Uhyve argument capture requires root KVM access")
        repository = Path(run.__file__).resolve().parents[3]
        runner = repository / "reader-hermit-pilot" / "deploy" / "uhyve" / "run.sh"
        with tempfile.TemporaryDirectory(prefix="reader-uhyve-args-") as directory:
            root = Path(directory)
            state = root / "state"
            reader = state / "reader"
            reader.mkdir(parents=True, mode=0o700)
            state.chmod(0o700)
            (state / "reader.slots").write_bytes(b"")
            guest = root / "guest.elf"
            guest.write_bytes(b"test-only guest placeholder")
            fake_bin = root / "bin"
            fake_bin.mkdir()
            fake_ip = fake_bin / "ip"
            fake_ip.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            fake_ip.chmod(0o755)
            capture = root / "uhyve-args.txt"
            fake_uhyve = root / "uhyve"
            fake_uhyve.write_text(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$CAPTURE\"\n",
                encoding="utf-8",
            )
            fake_uhyve.chmod(0o755)
            environment = os.environ.copy()
            environment.update(
                PATH=f"{fake_bin}:{environment.get('PATH', '')}",
                TMPDIR=directory,
                UHYVE_BIN=str(fake_uhyve),
                CAPTURE=str(capture),
            )
            pin = "a" * 64
            completed = subprocess.run(
                [
                    str(runner),
                    str(guest),
                    "--state-dir",
                    str(state),
                    "--manifest-sha256",
                    pin,
                    "--tap",
                    "reader-canary",
                    "--ip",
                    "10.254.250.2",
                    "--prefix",
                    "30",
                    "--gateway",
                    "10.254.250.1",
                    "--memory",
                    "512MiB",
                    "--cpus",
                    "1",
                    "--",
                    "--session-cookie-name",
                    "private_reader_session_v20",
                ],
                capture_output=True,
                text=True,
                check=False,
                env=environment,
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)
            arguments = capture.read_text(encoding="utf-8").splitlines()
            application_separator = len(arguments) - 1 - arguments[::-1].index("--")
            application_arguments = arguments[application_separator + 1 :]
            self.assertEqual(
                application_arguments,
                [pin, "--session-cookie-name", "private_reader_session_v20"],
            )

    def test_browser_session_post_sends_same_origin_provenance(self) -> None:
        recorded: dict[str, object] = {}

        class Response:
            status = 204

            def read(self, _limit: int) -> bytes:
                return b""

            def getheader(self, _name: str) -> None:
                return None

        class Connection:
            def __init__(self, *_args: object, **_kwargs: object) -> None:
                pass

            def request(self, method: str, target: str, **kwargs: object) -> None:
                recorded.update(method=method, target=target, **kwargs)

            def getresponse(self) -> Response:
                return Response()

            def close(self) -> None:
                pass

        with mock.patch.object(run.http.client, "HTTPConnection", Connection):
            status, _cookie = run.browser_session_post(b"{}")

        self.assertEqual(status, 204)
        self.assertEqual(recorded["method"], "POST")
        self.assertEqual(recorded["target"], "/api/private-reader/web/session")
        headers = recorded["headers"]
        self.assertIsInstance(headers, dict)
        self.assertEqual(headers["Origin"], "https://reader.test")
        self.assertEqual(headers["X-Private-Reader-Request"], "same-origin")
        self.assertEqual(headers["Sec-Fetch-Site"], "same-origin")

    def test_secure_cookie_browser_probe_sends_custom_provenance_marker(self) -> None:
        probe = run.browser_probe_html("invite", "session-id", "session-secret")
        self.assertIn(b'"X-Private-Reader-Request": "same-origin"', probe)

    def test_guest_addresses_are_private_ipv4_addresses_on_the_same_lab_subnet(self) -> None:
        guest = ipaddress.ip_address(run.GUEST_IP)
        gateway = ipaddress.ip_address(run.GATEWAY_IP)
        subnet = ipaddress.ip_network(f"{run.GATEWAY_IP}/30", strict=False)

        self.assertTrue(guest.is_private)
        self.assertTrue(gateway.is_private)
        self.assertNotEqual(guest, gateway)
        self.assertIn(guest, subnet)
        self.assertIn(gateway, subnet)

    def test_hermit_guest_seccomp_is_not_applicable_and_host_filter_is_pending(self) -> None:
        gates = {item["id"]: item for item in run.result_gates()}
        self.assertEqual(gates["guest-seccomp"]["status"], "not_applicable")
        self.assertIn("Hermit is a unikernel", gates["guest-seccomp"]["reason"])
        self.assertEqual(gates["uhyve-host-syscall-filter"]["status"], "not_run")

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

    def test_e2e_temp_root_is_existing_writable_directory_and_rejects_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            scratch = root / "scratch"
            scratch.mkdir(mode=0o700)
            self.assertEqual(run.private_temp_root(scratch), scratch.resolve())

            link = root / "scratch-link"
            link.symlink_to(scratch, target_is_directory=True)
            with self.assertRaisesRegex(run.HarnessError, "existing real directory"):
                run.private_temp_root(link)
            with self.assertRaisesRegex(run.HarnessError, "existing real directory"):
                run.private_temp_root(root / "missing")

    def test_cli_temp_root_defaults_and_accepts_override(self) -> None:
        argv = [
            "--guest", "guest",
            "--runner", "runner",
            "--admin", "admin",
            "--mint", "mint",
            "--uhyve", "uhyve",
            "--snapshot", "snapshot",
            "--manifest-sha256", "0" * 64,
            "--result-dir", "result",
            "--ack-lab", run.ACK,
        ]
        self.assertEqual(run.parser().parse_args(argv).temp_root, Path("/tmp"))
        override = Path("/var/tmp/reader-hermit-e2e")
        self.assertEqual(
            run.parser().parse_args(argv + ["--temp-root", str(override)]).temp_root,
            override,
        )

    def test_guest_runner_uses_private_temp_root_for_uhyve_scratch(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            expected = object()
            with mock.patch.object(run.subprocess, "Popen", return_value=expected) as popen:
                process = run.launch_guest(
                    ["runner", "guest"], Path("/usr/bin/uhyve"), root / "serial.log",
                    temp_root=root,
                )
            self.assertIs(process, expected)
            self.assertEqual(popen.call_args.kwargs["env"]["TMPDIR"], str(root))

    def test_disposable_invite_helper_uses_the_private_workspace_parent_as_tmpdir(self) -> None:
        work = Path("/run/reader-hermit-e2e-fixture")
        self.assertEqual(run.e2e_support_environment(work), {
            "READER_HERMIT_E2E_NETNS": "1",
            "TMPDIR": "/run",
        })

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
            len(run.GATE_REASONS)
            - len(run.VERIFIED_HTTP_GATES)
            - len(run.NOT_APPLICABLE_GATES),
        )

    def test_secure_cookie_probe_is_opt_in(self) -> None:
        argv = [
            "--guest", "guest",
            "--runner", "runner",
            "--admin", "admin",
            "--mint", "mint",
            "--uhyve", "uhyve",
            "--snapshot", "snapshot",
            "--manifest-sha256", "0" * 64,
            "--result-dir", "result",
            "--ack-lab", run.ACK,
        ]
        self.assertFalse(run.parser().parse_args(argv).browser_secure_cookie)
        self.assertTrue(
            run.parser().parse_args(argv + ["--browser-secure-cookie"]).browser_secure_cookie
        )

    def test_parallel_canary_cookie_name_is_validated_and_forwarded(self) -> None:
        argv = [
            "--guest", "guest",
            "--runner", "runner",
            "--admin", "admin",
            "--mint", "mint",
            "--uhyve", "uhyve",
            "--snapshot", "snapshot",
            "--manifest-sha256", "0" * 64,
            "--result-dir", "result",
            "--ack-lab", run.ACK,
        ]
        default_args = run.parser().parse_args(argv)
        self.assertIsNone(default_args.session_cookie_name)
        self.assertEqual(run.guest_cookie_arguments(run.DEFAULT_SESSION_COOKIE_NAME), [])

        cookie_name = "private_reader_session_v20"
        canary_args = run.parser().parse_args(argv + ["--session-cookie-name", cookie_name])
        self.assertEqual(canary_args.session_cookie_name, cookie_name)
        self.assertTrue(run.valid_session_cookie_name(cookie_name))
        self.assertEqual(
            run.guest_cookie_arguments(cookie_name),
            ["--", "--session-cookie-name", cookie_name],
        )
        for invalid in ("", "reader; Path=/", "a" * 129, "עברית-cookie"):
            with self.subTest(cookie_name=invalid):
                self.assertFalse(run.valid_session_cookie_name(invalid))

    def test_browser_probe_uses_the_selected_cookie_name_without_exposing_it(self) -> None:
        document = run.browser_probe_html(
            "browser-invite-" + "a" * 64,
            "b" * 32,
            "c" * 64,
            "private_reader_session_v20",
        ).decode("utf-8")
        self.assertIn('startsWith(cookieName + "=")', document)
        self.assertIn('const cookieName = "private_reader_session_v20";', document)
        self.assertNotIn('startsWith("private_reader_session=")', document)

    def test_chrome_probe_runs_sandboxed_as_an_unprivileged_user(self) -> None:
        with self.assertRaises(run.HarnessError):
            run.browser_process_options(0, 0)
        self.assertEqual(
            run.browser_process_options(65534, 65534),
            {"user": 65534, "group": 65534, "extra_groups": ()},
        )
        command = run.chrome_probe_command(
            Path("/usr/bin/google-chrome"),
            Path("/tmp/reader-probe-profile"),
            "https://reader.test:43210/__reader_e2e__/secure-cookie.html",
        )
        self.assertNotIn("--no-sandbox", command)
        self.assertIn("--user-data-dir=/tmp/reader-probe-profile", command)

    def test_browser_session_cookie_requires_exact_security_attributes(self) -> None:
        token = "browser-session-" + "a" * 64
        good = f"private_reader_session={token}; Path=/; Secure; HttpOnly; SameSite=Strict"
        self.assertEqual(run.parse_browser_session_cookie(good), token)
        canary = (
            f"private_reader_session_v20={token}; Path=/; Secure; HttpOnly; SameSite=Strict"
        )
        self.assertEqual(
            run.parse_browser_session_cookie(canary, "private_reader_session_v20"), token
        )
        self.assertIsNone(run.parse_browser_session_cookie(canary))
        self.assertEqual(
            run.parse_browser_session_cookie(
                f"private_reader_session={token}; path=/; secure; httponly; samesite=strict"
            ),
            token,
        )
        for malformed in (
            f"private_reader_session={token}; Path=/; NotSecure; HttpOnly; SameSite=Strict",
            f"private_reader_session={token}; Path=/; Secure=false; HttpOnly; SameSite=Strict",
            f"private_reader_session={token}; Path=/; Secure; NotHttpOnly; SameSite=Strict",
            f"private_reader_session={token}; Path=/; Secure; HttpOnly=false; SameSite=Strict",
        ):
            with self.subTest(cookie=malformed):
                self.assertIsNone(run.parse_browser_session_cookie(malformed))

    def test_openssl_requires_root_owned_nonwritable_binary_and_path(self) -> None:
        def metadata(mode: int, uid: int = 0) -> os.stat_result:
            return os.stat_result((mode, 0, 0, 1, uid, 0, 0, 0, 0, 0))

        binary = metadata(run.stat.S_IFREG | 0o755)
        root_directory = metadata(run.stat.S_IFDIR | 0o755)
        run.validate_trusted_openssl_metadata(binary, [root_directory])

        with self.assertRaisesRegex(run.HarnessError, "owned by root"):
            run.validate_trusted_openssl_metadata(
                metadata(run.stat.S_IFREG | 0o755, uid=1000), [root_directory])
        for writable_mode in (run.stat.S_IWGRP, run.stat.S_IWOTH):
            with self.subTest(writable_mode=writable_mode), self.assertRaisesRegex(
                run.HarnessError, "not be group- or world-writable"
            ):
                run.validate_trusted_openssl_metadata(
                    metadata(run.stat.S_IFREG | 0o755 | writable_mode), [root_directory])

        with self.assertRaisesRegex(run.HarnessError, "root-owned directories"):
            run.validate_trusted_openssl_metadata(
                binary, [metadata(run.stat.S_IFDIR | 0o755, uid=1000)])
        with self.assertRaisesRegex(run.HarnessError, "untrusted writable directory"):
            run.validate_trusted_openssl_metadata(
                binary, [metadata(run.stat.S_IFDIR | 0o775)])
        # A root-owned sticky directory such as /tmp protects a root-owned
        # executable from replacement even though it is writable by others.
        run.validate_trusted_openssl_metadata(
            binary, [metadata(run.stat.S_IFDIR | 0o1777)])

    def test_guest_proxy_normalizes_ephemeral_host_port_and_closes(self) -> None:
        request = (
            b"POST /api/private-reader/web/session HTTP/1.1\r\n"
            b"Host: reader.test:43210\r\n"
            b"Connection: keep-alive\r\n"
            b"Content-Type: application/json\r\n"
            b"Content-Length: 2\r\n\r\n"
        )
        forwarded = run.normalize_guest_host_header(request)
        self.assertIn(b"Host: reader.test\r\n", forwarded)
        self.assertNotIn(b"reader.test:43210", forwarded)
        self.assertIn(b"Connection: close\r\n", forwarded)
        self.assertNotIn(b"Connection: keep-alive", forwarded)

    def test_browser_gate_passes_only_when_explicitly_reported(self) -> None:
        baseline = {item["id"]: item for item in run.result_gates(run.VERIFIED_HTTP_GATES)}
        self.assertEqual(baseline["browser-secure-cookie"]["status"], "not_run")

        secure = {item["id"]: item for item in run.result_gates(
            run.VERIFIED_HTTP_GATES | run.VERIFIED_BROWSER_GATES)}
        self.assertEqual(secure["browser-secure-cookie"]["status"], "passed")
        self.assertEqual(
            secure["browser-secure-cookie"]["reason"],
            "verified by the isolated HTTPS Chrome probe",
        )
        self.assertEqual(
            run.unrun_gate_count(run.VERIFIED_HTTP_GATES | run.VERIFIED_BROWSER_GATES),
            len(run.GATE_REASONS)
            - len(run.VERIFIED_HTTP_GATES)
            - len(run.VERIFIED_BROWSER_GATES)
            - len(run.NOT_APPLICABLE_GATES),
        )

    def test_restart_gate_passes_only_after_explicit_verification(self) -> None:
        baseline = {item["id"]: item for item in run.result_gates(run.VERIFIED_HTTP_GATES)}
        self.assertEqual(baseline["restart-recovery"]["status"], "not_run")

        recovered_gates = run.VERIFIED_HTTP_GATES | run.VERIFIED_RESTART_GATES
        recovered = {item["id"]: item for item in run.result_gates(recovered_gates)}
        self.assertEqual(recovered["restart-recovery"]["status"], "passed")
        self.assertEqual(
            recovered["restart-recovery"]["reason"],
            "verified after guest stop/start with the same browser session",
        )
        self.assertEqual(
            run.unrun_gate_count(recovered_gates),
            len(run.GATE_REASONS) - len(recovered_gates) - len(run.NOT_APPLICABLE_GATES),
        )

    def test_restart_probe_reuses_session_for_library_and_passage_reads(self) -> None:
        cookie = "browser-session-" + "c" * 64
        cookie_name = "private_reader_session_v20"
        requests: list[tuple[str, str, str, str, str]] = []

        def authenticated_get(path: str, passed_cookie: str, label: str,
                              content_type: str, body_limit: int = 16 * 1024 * 1024,
                              *, cookie_name: str = run.DEFAULT_SESSION_COOKIE_NAME) -> bytes:
            requests.append((path, passed_cookie, label, content_type, cookie_name))
            if path == "/api/catalog.json":
                return b'{"schema":1,"kind":"root"}'
            if path == "/library-data.js":
                return b"var DJANGO_DATA_VARS = {};"
            if path.startswith("/api/v3/texts/"):
                return b'{"versions":[{"text":"fixture"}]}'
            raise AssertionError(f"unexpected authenticated path: {path}")

        with (
            mock.patch.object(run, "browser_session_status", return_value=204) as status,
            mock.patch.object(run, "authenticated_get", side_effect=authenticated_get),
        ):
            checks = run.verify_restarted_browser_session(cookie, cookie_name=cookie_name)

        status.assert_called_once_with(cookie, cookie_name=cookie_name)
        self.assertEqual([request[0] for request in requests], [
            "/api/catalog.json",
            "/library-data.js",
            "/api/v3/texts/Genesis%201%3A1?version=hebrew&version=english",
        ])
        self.assertTrue(all(request[1] == cookie for request in requests))
        self.assertTrue(all(request[4] == cookie_name for request in requests))
        self.assertIn("post-restart browser session status: 204", checks)
        self.assertIn("post-restart authenticated PWA library: 200 application/javascript", checks)
        self.assertIn("post-restart authenticated real passage: 200 application/json", checks)

    def test_restart_probe_refuses_reads_when_original_session_is_not_valid(self) -> None:
        with (
            mock.patch.object(run, "browser_session_status", return_value=401),
            mock.patch.object(run, "authenticated_get") as authenticated_get,
            self.assertRaisesRegex(
                run.HarnessError, "did not survive the guest restart"
            ),
        ):
            run.verify_restarted_browser_session("browser-session-" + "d" * 64)
        authenticated_get.assert_not_called()

    def test_second_boot_wait_ignores_ready_marker_from_first_boot(self) -> None:
        class ExitedGuest:
            def poll(self) -> int:
                return 1

        with tempfile.TemporaryDirectory() as temp:
            serial = Path(temp) / "serial.log"
            old_boot = run.READY_MARKERS[0]
            serial.write_bytes(old_boot)
            with self.assertRaisesRegex(run.HarnessError, "exited before all boot markers"):
                run.wait_for_boot(ExitedGuest(), serial, timeout=5, log_offset=len(old_boot))

    def test_probe_result_parser_reads_only_the_sanitized_result_element(self) -> None:
        parser = run.ProbeResultParser()
        parser.feed(
            '<script>invite="not-receipted"</script>'
            '<pre id="reader-e2e-result">'
            '{"secure_context":true,"exchange_status":204,'
            '"authenticated_status":204,"cookie_visible_to_document":false,"complete":true}'
            '</pre>'
        )
        self.assertEqual(parser.result(), {
            "secure_context": True,
            "exchange_status": 204,
            "authenticated_status": 204,
            "cookie_visible_to_document": False,
            "complete": True,
        })

    def test_serial_evidence_redacts_invite_and_session_values(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "raw-serial.log"
            destination = root / "serial.log"
            invite = "browser-invite-" + "a" * 64
            session_secret = "b" * 64
            source.write_text(f"invite={invite} session_secret={session_secret}\n", encoding="ascii")
            run.persist_redacted_serial(source, destination, [invite, session_secret])
            saved = destination.read_text(encoding="ascii")
            self.assertNotIn(invite, saved)
            self.assertNotIn(session_secret, saved)
            self.assertIn("[REDACTED]", saved)
            self.assertEqual(destination.stat().st_mode & 0o777, 0o600)


if __name__ == "__main__":
    unittest.main()
