"""Non-KVM refusal tests for the disposable Hermit E2E harness."""

from __future__ import annotations

import contextlib
import hashlib
import io
import ipaddress
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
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


def public_pwa_fixture() -> dict[str, bytes]:
    metadata = (
        b'{"title":"Genesis","sections":[{"ref":"Genesis 1",'
        b'"versions":[{"v":0,"sha256":"' + b"a" * 64 + b'"},'
        b'{"v":1,"sha256":"' + b"b" * 64 + b'"}]}],'
        b'"versions":[{"request":"hebrew","language":"he","edition":"Hebrew fixture"},'
        b'{"request":"english","language":"en","edition":"English fixture"}]}'
    )
    library = b"var DJANGO_DATA_VARS = {\"toc\":[]};"
    pins = (
        '{"schema":1,"catalog_sha256":"'
        + hashlib.sha256(library).hexdigest()
        + '","works":[{"title":"Genesis","key":"0123456789abcdef01234567",'
        + '"sha256":"' + hashlib.sha256(metadata).hexdigest() + '"}]}'
    ).encode()
    config = (
        '{"schema":1,"library_pins_sha256":"'
        + hashlib.sha256(pins).hexdigest()
        + '"}'
    ).encode()
    return {
        "/reader-data/private-reader-config.json": config,
        "/reader-data/library-pins.json": pins,
        "/reader-data/library/0123456789abcdef01234567.json": metadata,
        "/library-data.js": library,
        "/api/catalog.json": b'{"schema":1,"kind":"root"}',
        "/api/v3/texts/Genesis_1?fill_in_missing_segments=0&version=hebrew&version=english": (
            b'{"ref":"Genesis 1","indexTitle":"Genesis",'
            b'"isSpanning":false,"versions":[{},{}]}'
        ),
    }


class HarnessSafetyTests(unittest.TestCase):
    def test_guest_startup_keeps_manifest_pin_and_forwards_public_cookie_options(self) -> None:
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
                    "--public-reader",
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
                [
                    pin,
                    "--trusted-proxy-ip",
                    "10.254.250.1",
                    "--public-reader",
                    "--session-cookie-name",
                    "private_reader_session_v20",
                ],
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

    def test_public_session_status_and_reads_send_no_cookie(self) -> None:
        requests: list[tuple[str, str, dict[str, str]]] = []
        responses = [
            (204, None, b""),
            (200, "application/json", b'{"schema":1,"kind":"root"}'),
            (200, "application/json", b'{}'),
            (200, "application/json", b'{}'),
            (200, "application/json", b'{}'),
        ]

        class Response:
            def __init__(self, status: int, content_type: str | None, body: bytes) -> None:
                self.status = status
                self.content_type = content_type
                self.body = body

            def read(self, _limit: int) -> bytes:
                return self.body

            def getheader(self, name: str, default: str | None = None) -> str | None:
                if name.casefold() == "x-private-reader-access-mode" and self.status == 204:
                    return "public"
                if name.casefold() == "content-type":
                    return self.content_type or default
                return default

        class Connection:
            def __init__(self, *_args: object, **_kwargs: object) -> None:
                pass

            def request(self, method: str, target: str, *, headers: dict[str, str]) -> None:
                requests.append((method, target, headers))

            def getresponse(self) -> Response:
                return Response(*responses.pop(0))

            def close(self) -> None:
                pass

        with mock.patch.object(run.http.client, "HTTPConnection", Connection):
            status, access_mode = run.public_reader_session_status()
            body = run.public_get("/api/catalog.json", "pinned catalog", "application/json")
            bootstrap = run.public_get(
                "/reader-data/private-reader-config.json", "PWA bootstrap config",
                "application/json", body_limit=1_024)
            pins = run.public_get(
                "/reader-data/library-pins.json", "PWA library pins",
                "application/json", body_limit=8_000_000)
            metadata = run.public_get(
                "/reader-data/library/0123456789abcdef01234567.json", "work metadata",
                "application/json", body_limit=12_000_000)

        self.assertEqual((status, access_mode), (204, "public"))
        self.assertEqual(body, b'{"schema":1,"kind":"root"}')
        self.assertEqual((bootstrap, pins, metadata), (b"{}", b"{}", b"{}"))
        self.assertEqual([request[1] for request in requests], [
            "/api/private-reader/web/session",
            "/api/catalog.json",
            "/reader-data/private-reader-config.json",
            "/reader-data/library-pins.json",
            "/reader-data/library/0123456789abcdef01234567.json",
        ])
        self.assertTrue(all("Cookie" not in headers for _, _, headers in requests))

    def test_public_reader_access_checks_session_catalog_library_and_passage(self) -> None:
        calls: list[tuple[str, str, str, int]] = []
        fixtures = public_pwa_fixture()

        def public_get(path: str, label: str, content_type: str,
                       body_limit: int = 16 * 1024 * 1024) -> bytes:
            calls.append((path, label, content_type, body_limit))
            try:
                return fixtures[path]
            except KeyError as error:
                raise AssertionError(f"unexpected public path: {path}") from error

        with (
            mock.patch.object(run, "public_reader_session_status", return_value=(204, "public")) as status,
            mock.patch.object(run, "public_get", side_effect=public_get),
        ):
            checks = run.verify_public_reader_access()

        status.assert_called_once_with()
        self.assertEqual([call[0] for call in calls], [
            "/reader-data/private-reader-config.json",
            "/reader-data/library-pins.json",
            "/api/catalog.json",
            "/library-data.js",
            "/reader-data/library/0123456789abcdef01234567.json",
            "/api/v3/texts/Genesis_1?fill_in_missing_segments=0&version=hebrew&version=english",
        ])
        self.assertEqual(calls[0][3], 1_024)
        self.assertEqual(calls[1][3], 8_000_000)
        self.assertEqual(calls[3][3], 3_000_000)
        self.assertEqual(calls[4][3], 12_000_000)
        self.assertEqual(calls[5][3], 12_000_000)
        self.assertIn("public session status without cookie: 204, access mode public", checks)
        self.assertIn("anonymous public PWA bootstrap config: 200 application/json", checks)
        self.assertIn("anonymous public PWA pin manifest: 200, digest matched", checks)
        self.assertIn("anonymous public work metadata: 200, digest matched", checks)
        self.assertIn(
            "anonymous public passage matching pinned metadata: 200 application/json",
            checks,
        )

    def test_public_rate_limit_probe_sends_no_cookie_and_forwards_test_client_ip(self) -> None:
        recorded: dict[str, object] = {}

        class Response:
            status = 429

            def read(self, _limit: int) -> bytes:
                return b"Too many requests"

            def getheader(self, name: str) -> str | None:
                return "3" if name == "Retry-After" else None

        class Connection:
            def __init__(self, *_args: object, **_kwargs: object) -> None:
                pass

            def request(self, method: str, target: str, *, headers: dict[str, str]) -> None:
                recorded.update(method=method, target=target, headers=headers)

            def getresponse(self) -> Response:
                return Response()

            def close(self) -> None:
                pass

        with mock.patch.object(run.http.client, "HTTPConnection", Connection):
            status, retry_after = run.public_reader_rate_limit_probe(
                run.PUBLIC_RATE_LIMIT_TEST_CLIENT)

        self.assertEqual((status, retry_after), (429, "3"))
        self.assertEqual(recorded["method"], "GET")
        self.assertEqual(recorded["target"], "/api/private-reader/web/session")
        headers = recorded["headers"]
        self.assertIsInstance(headers, dict)
        self.assertEqual(headers["X-Forwarded-For"], run.PUBLIC_RATE_LIMIT_TEST_CLIENT)
        self.assertNotIn("Cookie", headers)

    def test_public_rate_limit_probe_checks_retry_after_and_forwarded_client_isolation(self) -> None:
        counts: dict[str, int] = {}
        lock = threading.Lock()

        def probe(forwarded_client_ip: str) -> tuple[int, str | None]:
            with lock:
                counts[forwarded_client_ip] = counts.get(forwarded_client_ip, 0) + 1
                count = counts[forwarded_client_ip]
            if forwarded_client_ip == run.PUBLIC_RATE_LIMIT_TEST_CLIENT and count > 90:
                return 429, "1"
            return 204, None

        with mock.patch.object(run, "public_reader_rate_limit_probe", side_effect=probe):
            checks = run.verify_public_reader_rate_limit()

        self.assertEqual(counts[run.PUBLIC_RATE_LIMIT_TEST_CLIENT],
                         run.PUBLIC_RATE_LIMIT_TEST_REQUESTS)
        self.assertEqual(counts[run.PUBLIC_RATE_LIMIT_TEST_OTHER_CLIENT], 1)
        self.assertIn("anonymous public rate-limit burst: HTTP 429 with Retry-After 1", checks)
        self.assertIn(
            "anonymous public rate-limit forwarded-client isolation: separate client returned 204",
            checks,
        )

    def test_public_rate_limit_probe_rejects_invalid_retry_after(self) -> None:
        with mock.patch.object(run, "public_reader_rate_limit_probe", return_value=(429, "0")):
            with self.assertRaisesRegex(run.HarnessError, "positive Retry-After"):
                run.verify_public_reader_rate_limit()

    def test_public_state_setup_does_not_issue_a_browser_invitation(self) -> None:
        labels: list[str] = []

        def run_private(argv: list[str | Path], label: str, **_kwargs: object) -> str:
            labels.append(label)
            if label == "initialize fresh broker":
                Path(argv[2]).mkdir(mode=0o700)
            elif label == "create fresh WireGuard hub keys":
                Path(argv[2]).mkdir(mode=0o700)
                return "nodekey:" + "a" * 64
            elif label == "create fresh lab discovery key":
                return "descriptor:x25519:" + "b" * 43
            elif label == "issue one test invitation":
                invitation = Path(argv[-2])
                invitation.mkdir(mode=0o700)
                (invitation / "bootstrap.json").write_text("{}", encoding="utf-8")
            elif label == "create fresh durable state image":
                Path(argv[-1]).write_bytes(b"disposable state image")
            return ""

        with tempfile.TemporaryDirectory() as temp:
            with mock.patch.object(run, "run_private", side_effect=run_private):
                _state, browser_invite = run.create_fresh_state(
                    Path(temp), Path("admin"), Path("mint"), create_browser_invite=False)

            self.assertIsNone(browser_invite)
            self.assertNotIn("issue one disposable browser invitation", labels)
            self.assertFalse((Path(temp) / "browser-invite.code").exists())

    def test_public_print_probe_uses_no_cookie_and_checks_same_origin_provenance(self) -> None:
        requests: list[dict[str, object]] = []
        statuses = [400, 403]

        class Response:
            def __init__(self, status: int) -> None:
                self.status = status

            def read(self, _limit: int) -> bytes:
                return b""

        class Connection:
            def __init__(self, *_args: object, **_kwargs: object) -> None:
                pass

            def request(self, method: str, target: str, **kwargs: object) -> None:
                requests.append({"method": method, "target": target, **kwargs})

            def getresponse(self) -> Response:
                return Response(statuses.pop(0))

            def close(self) -> None:
                pass

        with mock.patch.object(run.http.client, "HTTPConnection", Connection):
            checks = run.verify_print_route(public_reader=True)

        self.assertEqual(len(requests), 2)
        self.assertTrue(all(item["method"] == "POST" for item in requests))
        self.assertTrue(all(item["target"] == "/api/print/v1/render" for item in requests))
        self.assertTrue(all(item["body"] == b"{}" for item in requests))
        first_headers = requests[0]["headers"]
        second_headers = requests[1]["headers"]
        self.assertIsInstance(first_headers, dict)
        self.assertIsInstance(second_headers, dict)
        self.assertTrue(all("Cookie" not in item["headers"] for item in requests))
        self.assertEqual(first_headers["Host"], "127.0.0.1")
        self.assertEqual(first_headers["Origin"], "http://127.0.0.1")
        self.assertEqual(first_headers["X-Private-Reader-Request"], "same-origin")
        self.assertEqual(first_headers["Sec-Fetch-Site"], "same-origin")
        self.assertEqual(second_headers["Host"], "127.0.0.1")
        self.assertNotIn("Origin", second_headers)
        self.assertIn(
            "loopback same-origin public print request without cookie reached payload validation: 400",
            checks,
        )
        self.assertIn("loopback public print request without same-origin provenance: 403", checks)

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

    def test_public_reader_report_marks_only_anonymous_gates_passed(self) -> None:
        gates = {
            item["id"]: item
            for item in run.result_gates(run.VERIFIED_PUBLIC_HTTP_GATES, public_reader=True)
        }
        for gate in run.VERIFIED_PUBLIC_HTTP_GATES:
            self.assertEqual(gates[gate]["status"], "passed")
        self.assertEqual(gates["public-reader-rate-limit"]["status"], "not_run")
        for gate in (
            "browser-session-http-contract",
            "browser-invite-replay",
            "authenticated-pinned-library-read",
            "restart-recovery",
            "pdf-rendering-parity",
        ):
            with self.subTest(gate=gate):
                self.assertEqual(gates[gate]["status"], "not_run")
        self.assertEqual(
            run.unrun_gate_count(run.VERIFIED_PUBLIC_HTTP_GATES, public_reader=True),
            len(run.GATE_REASONS)
            - len(run.VERIFIED_PUBLIC_HTTP_GATES)
            - len(run.NOT_APPLICABLE_GATES),
        )

        rate_limited = {
            item["id"]: item
            for item in run.result_gates(
                run.VERIFIED_PUBLIC_HTTP_GATES | run.VERIFIED_PUBLIC_RATE_LIMIT_GATES,
                public_reader=True,
            )
        }
        self.assertEqual(rate_limited["public-reader-rate-limit"]["status"], "passed")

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

    def test_android_print_probe_is_opt_in_and_has_explicit_private_inputs(self) -> None:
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
        ordinary = run.parser().parse_args(argv)
        self.assertFalse(ordinary.android_print_probe)
        run.validate_android_probe_args(ordinary)

        android = run.parser().parse_args(argv + [
            "--android-print-probe",
            "--android-peer-ip", "100.64.0.11",
            "--android-cert", "tailscale.crt",
            "--android-key", "tailscale.key",
            "--android-probe-seconds", "30",
        ])
        self.assertTrue(android.android_print_probe)
        run.validate_android_probe_args(android)
        with self.assertRaisesRegex(run.HarnessError, "requires --android-peer-ip"):
            run.validate_android_probe_args(run.parser().parse_args(argv + ["--android-print-probe"]))
        with self.assertRaisesRegex(run.HarnessError, "cannot be combined"):
            run.validate_android_probe_args(run.parser().parse_args(argv + [
                "--android-print-probe", "--browser-secure-cookie",
                "--android-peer-ip", "100.64.0.11",
                "--android-cert", "tailscale.crt", "--android-key", "tailscale.key",
            ]))
        with self.assertRaisesRegex(run.HarnessError, "between 30 and 600"):
            run.validate_android_probe_duration(601)

    def test_android_public_http_probe_requires_public_mode_and_bounded_window(self) -> None:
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
        ordinary = run.parser().parse_args(argv)
        self.assertFalse(ordinary.android_public_http_probe)
        run.validate_android_probe_args(ordinary)

        android = run.parser().parse_args(argv + [
            "--public-reader",
            "--android-public-http-probe",
            "--android-probe-seconds", "30",
        ])
        self.assertTrue(android.android_public_http_probe)
        self.assertTrue(android.public_reader)
        self.assertIsNone(android.android_peer_ip)
        self.assertIsNone(android.android_cert)
        self.assertIsNone(android.android_key)
        run.validate_android_probe_args(android)
        run.validate_mode_options(android)

        missing_window = run.parser().parse_args(argv + [
            "--public-reader", "--android-public-http-probe",
        ])
        with self.assertRaisesRegex(run.HarnessError, "explicit --android-probe-seconds"):
            run.validate_android_probe_args(missing_window)

        no_public = run.parser().parse_args(argv + [
            "--android-public-http-probe", "--android-probe-seconds", "30",
        ])
        run.validate_android_probe_args(no_public)
        with self.assertRaisesRegex(run.HarnessError, "requires --public-reader"):
            run.validate_mode_options(no_public)

        tls_inputs = run.parser().parse_args(argv + [
            "--public-reader", "--android-public-http-probe",
            "--android-peer-ip", "100.64.0.11",
        ])
        with self.assertRaisesRegex(run.HarnessError, "does not use peer or TLS"):
            run.validate_android_probe_args(tls_inputs)

        for seconds in (29, 601):
            with self.subTest(seconds=seconds):
                invalid_window = run.parser().parse_args(argv + [
                    "--public-reader", "--android-public-http-probe",
                    "--android-probe-seconds", str(seconds),
                ])
                with self.assertRaisesRegex(run.HarnessError, "between 30 and 600"):
                    run.validate_android_probe_args(invalid_window)

        conflicting = run.parser().parse_args(argv + [
            "--public-reader", "--android-public-http-probe", "--android-print-probe",
            "--android-probe-seconds", "30",
        ])
        run.validate_android_probe_args(conflicting)
        with self.assertRaisesRegex(run.HarnessError, "cannot be combined"):
            run.validate_mode_options(conflicting)

    def test_android_public_https_probe_requires_public_mode_tailnet_peer_and_bounded_window(self) -> None:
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
        ordinary = run.parser().parse_args(argv)
        self.assertFalse(ordinary.android_public_https_probe)

        missing_peer = run.parser().parse_args(argv + [
            "--public-reader", "--android-public-https-probe",
            "--android-probe-seconds", "30",
        ])
        with self.assertRaisesRegex(run.HarnessError, "requires --android-peer-ip"):
            run.validate_android_probe_args(missing_peer)

        android = run.parser().parse_args(argv + [
            "--public-reader", "--android-public-https-probe",
            "--android-peer-ip", "100.64.0.11",
            "--android-cert", "tailscale.crt",
            "--android-key", "tailscale.key",
            "--android-probe-seconds", "30",
        ])
        self.assertTrue(android.android_public_https_probe)
        self.assertTrue(android.public_reader)
        run.validate_android_probe_args(android)
        run.validate_mode_options(android)

        missing_window = run.parser().parse_args(argv + [
            "--public-reader", "--android-public-https-probe",
            "--android-peer-ip", "100.64.0.11",
            "--android-cert", "tailscale.crt", "--android-key", "tailscale.key",
        ])
        with self.assertRaisesRegex(run.HarnessError, "explicit --android-probe-seconds"):
            run.validate_android_probe_args(missing_window)

        no_public = run.parser().parse_args(argv + [
            "--android-public-https-probe",
            "--android-peer-ip", "100.64.0.11",
            "--android-cert", "tailscale.crt", "--android-key", "tailscale.key",
            "--android-probe-seconds", "30",
        ])
        run.validate_android_probe_args(no_public)
        with self.assertRaisesRegex(run.HarnessError, "requires --public-reader"):
            run.validate_mode_options(no_public)

        with self.assertRaisesRegex(run.HarnessError, "between 30 and 600"):
            run.validate_android_probe_duration(601)

        conflicting = run.parser().parse_args(argv + [
            "--public-reader", "--android-public-https-probe", "--android-print-probe",
            "--android-peer-ip", "100.64.0.11",
            "--android-cert", "tailscale.crt", "--android-key", "tailscale.key",
            "--android-probe-seconds", "30",
        ])
        run.validate_android_probe_args(conflicting)
        with self.assertRaisesRegex(run.HarnessError, "cannot be combined"):
            run.validate_mode_options(conflicting)

    def test_android_probe_fails_closed_on_missing_or_offline_tailnet_peer(self) -> None:
        status = '''{"Self":{"DNSName":"reader-node.example.ts.net.","TailscaleIPs":["100.64.0.10","fd7a:115c:a1e0::10"]},"Peer":{"node":{"DNSName":"reader-peer.example.ts.net.","TailscaleIPs":["100.64.0.11","fd7a:115c:a1e0::11"],"Online":true}}}'''
        self.assertEqual(
            run.tailnet_probe_identity(status, "100.64.0.11"),
            ("100.64.0.10", "reader-node.example.ts.net"),
        )
        with self.assertRaisesRegex(run.HarnessError, "missing or offline"):
            run.tailnet_probe_identity(status.replace('"Online":true', '"Online":false'),
                                       "100.64.0.11")
        with self.assertRaisesRegex(run.HarnessError, "missing or offline"):
            run.tailnet_probe_identity(status, "100.64.0.12")
        with self.assertRaisesRegex(run.HarnessError, "outside the Tailscale IPv4 range"):
            run.tailnet_probe_identity(status, "192.0.2.10")
        with self.assertRaisesRegex(run.HarnessError, "local bind address is outside"):
            run.tailnet_probe_identity(
                status.replace("100.64.0.10", "192.0.2.10"), "100.64.0.11")
        with self.assertRaisesRegex(run.HarnessError, "not assigned to tailscale0"):
            run.require_tailscale_interface_address(
                "100.64.0.10", "3: tailscale0 inet 100.64.0.12/32 scope global")

    def test_android_probe_invitation_is_written_only_to_private_temporary_file(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            parent = Path(temporary) / "probe"
            parent.mkdir(mode=0o700)
            parent.chmod(0o700)
            source = parent / "source.code"
            destination = parent / "android.code"
            source.write_text("browser-invite-" + "a" * 64 + "\n", encoding="ascii")
            source.chmod(0o600)
            run.write_private_android_invite(source, destination)
            self.assertEqual(destination.stat().st_mode & 0o777, 0o600)
            self.assertEqual(destination.read_text(encoding="ascii"),
                             "browser-invite-" + "a" * 64 + "\n")

    def test_android_probe_requires_current_tailnet_certificate(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cert = root / "tls.crt"
            key = root / "tls.key"
            cert.write_text("test certificate placeholder", encoding="ascii")
            key.write_text("test key placeholder", encoding="ascii")
            key.chmod(0o600)
            decoded = {
                "notBefore": "Jan 1 00:00:00 2024 GMT",
                "notAfter": "Jan 1 00:00:00 2030 GMT",
                "subjectAltName": (("DNS", "reader-node.example.ts.net"),),
            }
            with mock.patch.object(run.ssl, "SSLContext"), \
                    mock.patch.object(run.ssl._ssl, "_test_decode_cert", return_value=decoded), \
                    mock.patch.object(run.time, "time", return_value=1_800_000_000):
                run.validate_tailnet_tls_pair(cert, key, "reader-node.example.ts.net")
            with mock.patch.object(run.ssl, "SSLContext"), \
                    mock.patch.object(run.ssl._ssl, "_test_decode_cert", return_value=decoded), \
                    mock.patch.object(run.time, "time", return_value=1_900_000_000):
                with self.assertRaisesRegex(run.HarnessError, "not currently valid"):
                    run.validate_tailnet_tls_pair(cert, key, "reader-node.example.ts.net")
            with mock.patch.object(run.ssl, "SSLContext"), \
                    mock.patch.object(run.ssl._ssl, "_test_decode_cert", return_value=decoded), \
                    mock.patch.object(run.time, "time", return_value=1_800_000_000):
                with self.assertRaisesRegex(run.HarnessError, "does not contain"):
                    run.validate_tailnet_tls_pair(cert, key, "other.example.ts.net")

    def test_runner_provenance_contains_source_hash_and_only_named_mode_flags(self) -> None:
        args = run.parser().parse_args([
            "--guest", "guest", "--runner", "runner", "--admin", "admin",
            "--mint", "mint", "--uhyve", "uhyve", "--snapshot", "snapshot",
            "--manifest-sha256", "0" * 64, "--result-dir", "result", "--ack-lab", run.ACK,
            "--android-print-probe", "--android-peer-ip", "100.64.0.11",
            "--android-cert", "tailscale.crt", "--android-key", "tailscale.key",
        ])
        provenance = run.runner_provenance(args)
        self.assertRegex(provenance["source_sha256"], r"^[0-9a-f]{64}$")
        self.assertEqual(provenance["mode_flags"], {
            "browser_secure_cookie": False,
            "android_print_probe": True,
            "android_public_http_probe": False,
            "android_public_https_probe": False,
            "public_reader": False,
        })
        self.assertEqual(set(provenance), {"source_sha256", "mode_flags"})

    def test_public_https_runner_provenance_marks_public_mode_without_peer_or_key(self) -> None:
        args = run.parser().parse_args([
            "--guest", "guest", "--runner", "runner", "--admin", "admin",
            "--mint", "mint", "--uhyve", "uhyve", "--snapshot", "snapshot",
            "--manifest-sha256", "0" * 64, "--result-dir", "result", "--ack-lab", run.ACK,
            "--public-reader", "--android-public-https-probe",
            "--android-peer-ip", "100.64.0.11",
            "--android-cert", "private-tailscale.crt", "--android-key", "private-tailscale.key",
            "--android-probe-seconds", "30",
        ])
        provenance = run.runner_provenance(args)
        self.assertRegex(provenance["source_sha256"], r"^[0-9a-f]{64}$")
        self.assertEqual(provenance["mode_flags"], {
            "browser_secure_cookie": False,
            "android_print_probe": False,
            "android_public_http_probe": False,
            "android_public_https_probe": True,
            "public_reader": True,
        })
        self.assertEqual(set(provenance), {"source_sha256", "mode_flags"})

    def test_android_probe_listener_gate_does_not_claim_emulator_or_print_success(self) -> None:
        gates = {item["id"]: item for item in run.result_gates(run.VERIFIED_ANDROID_PROBE_GATES)}
        self.assertEqual(gates["android-print-probe-listener"]["status"], "passed")
        self.assertEqual(gates["android-emulator"]["status"], "not_run")
        self.assertEqual(gates["pdf-rendering-parity"]["status"], "not_run")
        self.assertIn("Android emulator UI and print preview are not automatically verified",
                      gates["android-emulator"]["reason"])

    def test_android_public_http_probe_gate_does_not_claim_emulator_success(self) -> None:
        gates = {
            item["id"]: item
            for item in run.result_gates(
                run.VERIFIED_PUBLIC_HTTP_GATES | run.VERIFIED_ANDROID_PUBLIC_HTTP_PROBE_GATES,
                public_reader=True,
            )
        }
        self.assertEqual(gates["android-public-http-probe-listener"]["status"], "passed")
        self.assertIn("no Android request was recorded",
                      gates["android-public-http-probe-listener"]["reason"])
        self.assertEqual(gates["android-emulator"]["status"], "not_run")
        self.assertEqual(gates["android-print-probe-listener"]["status"], "not_run")

    def test_android_public_https_probe_gate_does_not_claim_emulator_success(self) -> None:
        gates = {
            item["id"]: item
            for item in run.result_gates(
                run.VERIFIED_PUBLIC_HTTP_GATES | run.VERIFIED_ANDROID_PUBLIC_HTTPS_PROBE_GATES,
                public_reader=True,
            )
        }
        self.assertEqual(gates["android-public-https-probe-listener"]["status"], "passed")
        self.assertIn("filtered to one Android peer", gates["android-public-https-probe-listener"]["reason"])
        self.assertEqual(gates["android-emulator"]["status"], "not_run")
        self.assertEqual(gates["android-print-probe-listener"]["status"], "not_run")

    def test_android_proxy_binds_requested_host_and_uses_private_unix_upstream(self) -> None:
        with mock.patch.object(run.ssl, "SSLContext"):
            relay = Path("/private/probe/guest.sock")
            proxy = run.LoopbackTlsProbeProxy(
                Path("unused.crt"), Path("unused.key"), None,
                bind_host="127.0.0.1", expected_peer_ip="127.0.0.2",
                upstream_unix_path=relay,
            )
        with proxy:
            self.assertEqual(proxy.bind_host, "127.0.0.1")
            self.assertEqual(proxy._expected_peer_ip, "127.0.0.2")
            self.assertEqual(proxy._upstream_unix_path, relay)

    def test_android_public_https_proxy_requires_exact_magicdns_host_and_rejects_cookies(self) -> None:
        with mock.patch.object(run.ssl, "SSLContext"):
            proxy = run.LoopbackTlsProbeProxy(
                Path("unused.crt"), Path("unused.key"), None,
                bind_host="127.0.0.1", expected_peer_ip="127.0.0.2",
                upstream_unix_path=Path("/private/probe/guest.sock"),
                anonymous_public_reader=True,
                external_host_name="reader-node.example.ts.net",
            )
        with proxy:
            self.assertEqual(proxy._expected_peer_ip, "127.0.0.2")
            self.assertTrue(proxy._anonymous_public_reader)
            self.assertEqual(
                proxy._expected_host_header,
                f"reader-node.example.ts.net:{proxy.port}".encode("ascii"),
            )
            self.assertFalse(run.has_http_header(
                b"GET /reader/ HTTP/1.1\r\nHost: reader-node.example.ts.net:12345\r\n\r\n",
                b"cookie",
            ))
            self.assertTrue(run.has_http_header(
                b"GET /reader/ HTTP/1.1\r\nCookie: private_reader_session=x\r\n\r\n",
                b"cookie",
            ))
            self.assertTrue(run.has_http_header(
                b"HTTP/1.1 200 OK\r\nSet-Cookie: session=x\r\n\r\n", b"set-cookie"
            ))
            anonymous_request = run.without_http_header(
                b"GET /reader/ HTTP/1.1\r\nHost: reader-node.example.ts.net:12345\r\n"
                b"Cookie: old_reader_session=private\r\nAccept: text/html\r\n\r\n",
                b"cookie",
            )
            self.assertNotIn(b"Cookie:", anonymous_request)
            self.assertIn(b"Accept: text/html", anonymous_request)

    def test_android_public_https_proxy_strips_request_cookies_and_rejects_set_cookie_response(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            relay_path = Path(temporary) / "guest.sock"
            relay = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            relay.bind(str(relay_path))
            relay.listen(1)
            received: list[bytes] = []
            completed = threading.Event()

            def serve_guest() -> None:
                try:
                    guest, _address = relay.accept()
                    with guest:
                        guest.settimeout(2)
                        data = bytearray()
                        while b"\r\n\r\n" not in data:
                            chunk = guest.recv(4096)
                            if not chunk:
                                break
                            data.extend(chunk)
                        received.append(bytes(data))
                        guest.sendall(
                            b"HTTP/1.1 200 OK\r\nSet-Cookie: guest=private\r\n"
                            b"Content-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                finally:
                    relay.close()
                    completed.set()

            server = threading.Thread(target=serve_guest, daemon=True)
            server.start()
            with mock.patch.object(run.ssl, "SSLContext") as context_type:
                context_type.return_value.wrap_socket.side_effect = (
                    lambda client, server_side: client
                )
                proxy = run.LoopbackTlsProbeProxy(
                    Path("unused.crt"), Path("unused.key"), None,
                    bind_host="127.0.0.1", expected_peer_ip="127.0.0.1",
                    upstream_unix_path=relay_path, anonymous_public_reader=True,
                    external_host_name="reader-node.example.ts.net",
                )
                with proxy:
                    request = (
                        f"GET /reader/ HTTP/1.1\r\nHost: reader-node.example.ts.net:{proxy.port}\r\n"
                        "Origin: https://reader-node.example.ts.net:" + str(proxy.port) + "\r\n"
                        "Cookie: old_reader_session=private\r\nConnection: close\r\n\r\n"
                    ).encode("ascii")
                    with socket.create_connection((proxy.bind_host, proxy.port), timeout=2) as client:
                        client.settimeout(2)
                        client.sendall(request)
                        response = client.recv(4096)
            server.join(timeout=2)
            self.assertTrue(completed.is_set())
            self.assertEqual(len(received), 1)
            self.assertNotIn(b"Cookie:", received[0])
            self.assertIn(
                f"Host: reader-node.example.ts.net:{proxy.port}".encode("ascii"),
                received[0],
            )
            self.assertTrue(response.startswith(b"HTTP/1.1 502 Bad Gateway\r\n"))
            self.assertNotIn(b"guest=private", response)

    def test_android_proxy_rejects_unexpected_source_before_tls_handler(self) -> None:
        with mock.patch.object(run.ssl, "SSLContext"):
            proxy = run.LoopbackTlsProbeProxy(
                Path("unused.crt"), Path("unused.key"), None,
                bind_host="127.0.0.1", expected_peer_ip="127.0.0.2",
                upstream_unix_path=Path("unused.sock"),
            )
        handler = mock.Mock()
        proxy._handle = handler
        with proxy:
            with socket.create_connection((proxy.bind_host, proxy.port), timeout=1) as client:
                client.settimeout(1)
                client.sendall(b"not TLS")
                try:
                    self.assertEqual(client.recv(1), b"")
                except ConnectionResetError:
                    pass
            self.assertFalse(handler.called)

    def test_android_proxy_dispatches_expected_source_to_tls_handler(self) -> None:
        with mock.patch.object(run.ssl, "SSLContext"):
            proxy = run.LoopbackTlsProbeProxy(
                Path("unused.crt"), Path("unused.key"), None,
                bind_host="127.0.0.1", expected_peer_ip="127.0.0.1",
                upstream_unix_path=Path("unused.sock"),
            )
        dispatched = threading.Event()

        def handle(client: socket.socket) -> None:
            client.close()
            dispatched.set()

        proxy._handle = handle
        with proxy:
            with socket.create_connection((proxy.bind_host, proxy.port), timeout=1):
                self.assertTrue(dispatched.wait(timeout=1))

    def test_android_public_http_proxy_binds_only_loopback(self) -> None:
        proxy = run.LoopbackHttpProbeProxy(Path("/private/probe/guest.sock"))
        with proxy:
            self.assertEqual(proxy.bind_host, "127.0.0.1")
            self.assertEqual(proxy._listener.getsockname()[0], "127.0.0.1")
            self.assertTrue(run.is_loopback_http_authority(f"127.0.0.1:{proxy.port}".encode()))
            self.assertTrue(run.is_loopback_http_authority(b"localhost:8080"))
            self.assertTrue(run.is_loopback_http_authority(b"[::1]:8080"))
            self.assertFalse(run.is_loopback_http_authority(b"0.0.0.0:8080"))
            self.assertFalse(run.is_loopback_http_authority(b"100.64.0.10:8080"))

    def test_android_public_http_proxy_forwards_without_cookies_and_preserves_loopback_origin(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            relay_path = Path(temporary) / "guest.sock"
            relay = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            relay.bind(str(relay_path))
            relay.listen(1)
            received: list[bytes] = []
            completed = threading.Event()
            response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"

            def serve_guest() -> None:
                try:
                    guest, _address = relay.accept()
                    with guest:
                        guest.settimeout(2)
                        data = bytearray()
                        while b"\r\n\r\n" not in data:
                            chunk = guest.recv(4096)
                            if not chunk:
                                break
                            data.extend(chunk)
                        received.append(bytes(data))
                        guest.sendall(response)
                finally:
                    relay.close()
                    completed.set()

            server = threading.Thread(target=serve_guest, daemon=True)
            server.start()
            proxy = run.LoopbackHttpProbeProxy(relay_path)
            with proxy:
                request = (
                    f"GET /reader/ HTTP/1.1\r\n"
                    f"Host: 127.0.0.1:{proxy.port}\r\n"
                    f"Origin: http://127.0.0.1:{proxy.port}\r\n"
                    "X-Private-Reader-Request: same-origin\r\n"
                    "Sec-Fetch-Site: same-origin\r\n\r\n"
                ).encode("ascii")
                with socket.create_connection((proxy.bind_host, proxy.port), timeout=2) as client:
                    client.settimeout(2)
                    client.sendall(request)
                    response_bytes = bytearray()
                    while True:
                        chunk = client.recv(4096)
                        if not chunk:
                            break
                        response_bytes.extend(chunk)
            server.join(timeout=2)
            self.assertTrue(completed.is_set())
            self.assertEqual(len(received), 1)
            self.assertIn(b"Host: 127.0.0.1:", received[0])
            self.assertIn(b"Origin: http://127.0.0.1:", received[0])
            self.assertNotIn(b"Cookie:", received[0])
            self.assertTrue(response_bytes.startswith(b"HTTP/1.1 200 OK\r\n"))
            self.assertTrue(response_bytes.endswith(b"ok"))

    def test_android_public_http_proxy_rejects_request_and_response_cookies(self) -> None:
        proxy = run.LoopbackHttpProbeProxy(Path("/missing/probe/guest.sock"))
        with proxy:
            cookie_request = (
                f"GET /reader/ HTTP/1.1\r\nHost: 127.0.0.1:{proxy.port}\r\n"
                "Cookie: private_reader_session=should-not-forward\r\n\r\n"
            ).encode("ascii")
            with socket.create_connection((proxy.bind_host, proxy.port), timeout=2) as client:
                client.settimeout(2)
                client.sendall(cookie_request)
                rejected = client.recv(4096)
            self.assertTrue(rejected.startswith(b"HTTP/1.1 403 Forbidden\r\n"))
            self.assertNotIn(b"should-not-forward", rejected)

        with tempfile.TemporaryDirectory() as temporary:
            relay_path = Path(temporary) / "guest.sock"
            relay = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            relay.bind(str(relay_path))
            relay.listen(1)

            def send_cookie_response() -> None:
                guest, _address = relay.accept()
                with guest:
                    guest.settimeout(2)
                    request_data = bytearray()
                    while b"\r\n\r\n" not in request_data:
                        chunk = guest.recv(4096)
                        if not chunk:
                            break
                        request_data.extend(chunk)
                    guest.sendall(
                        b"HTTP/1.1 200 OK\r\nSet-Cookie: leaked=1\r\n"
                        b"Content-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                relay.close()

            server = threading.Thread(target=send_cookie_response, daemon=True)
            server.start()
            proxy = run.LoopbackHttpProbeProxy(relay_path)
            with proxy:
                request = (
                    f"GET /reader/ HTTP/1.1\r\nHost: 127.0.0.1:{proxy.port}\r\n\r\n"
                ).encode("ascii")
                with socket.create_connection((proxy.bind_host, proxy.port), timeout=2) as client:
                    client.settimeout(2)
                    client.sendall(request)
                    rejected = client.recv(4096)
            server.join(timeout=2)
            self.assertTrue(rejected.startswith(b"HTTP/1.1 502 Bad Gateway\r\n"))
            self.assertNotIn(b"Set-Cookie", rejected)

    def test_android_public_http_proxy_shutdown_closes_listener_and_active_clients(self) -> None:
        proxy = run.LoopbackHttpProbeProxy(Path("/missing/probe/guest.sock"))
        with proxy:
            port = proxy.port
            client = socket.create_connection((proxy.bind_host, port), timeout=2)
            client.settimeout(2)
            client.sendall(b"GET /reader/ HTTP/1.1\r\n")
            deadline = time.monotonic() + 1
            while not proxy._workers and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(proxy._workers)
        try:
            self.assertIn(client.recv(1), (b"",))
        except (ConnectionResetError, OSError):
            pass
        finally:
            client.close()
        with self.assertRaises(OSError):
            socket.create_connection(("127.0.0.1", port), timeout=0.2)
        self.assertFalse(proxy._thread.is_alive())
        self.assertFalse(proxy._workers)

    def test_unix_relay_accepts_only_root_peer_credentials(self) -> None:
        class CredentialSocket:
            def __init__(self, uid: int, payload: bytes | None = None) -> None:
                self.uid = uid
                self.payload = payload

            def getsockopt(self, _level: int, _option: int, _size: int) -> bytes:
                if self.payload is not None:
                    return self.payload
                return struct.pack("3i", 1234, self.uid, 0)

        self.assertTrue(run._is_root_unix_peer(CredentialSocket(0)))
        self.assertFalse(run._is_root_unix_peer(CredentialSocket(1000)))
        self.assertFalse(run._is_root_unix_peer(CredentialSocket(0, b"bad")))

    def test_unix_relay_forwards_request_and_response_to_guest_socket(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            relay_path = Path(temporary) / "guest.sock"
            upstream, guest_side = socket.socketpair()
            client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            client.settimeout(2)
            request = b"GET /reader/ HTTP/1.1\r\nHost: reader.test\r\n\r\n"
            response = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"
            try:
                with mock.patch.object(run, "_is_root_unix_peer", return_value=True), \
                        mock.patch.object(run.socket, "create_connection", return_value=upstream) as connect:
                    with run.UnixSocketGuestRelay(relay_path):
                        client.connect(str(relay_path))
                        client.sendall(request)
                        client.shutdown(socket.SHUT_WR)
                        self.assertEqual(guest_side.recv(len(request)), request)
                        self.assertEqual(guest_side.recv(1), b"")
                        guest_side.sendall(response)
                        guest_side.shutdown(socket.SHUT_WR)
                        self.assertEqual(client.recv(len(response)), response)
                        self.assertEqual(client.recv(1), b"")
                    connect.assert_called_once_with((run.GUEST_IP, 8081), timeout=5)
            finally:
                client.close()
                guest_side.close()
                upstream.close()

    def test_process_group_sigterm_fallback_runs_cleanup_finally_before_return(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            ready = root / "ready"
            cleaned = root / "cleaned"
            script = """
import pathlib
import run
import signal
import sys
import time
ready = pathlib.Path(sys.argv[1])
cleaned = pathlib.Path(sys.argv[2])
signal.signal(signal.SIGINT, signal.SIG_IGN)
signal.signal(signal.SIGTERM, run.graceful_probe_shutdown)
ready.write_text("ready\\n", encoding="ascii")
try:
    time.sleep(30)
except run.GracefulProbeShutdown:
    pass
finally:
    cleaned.write_text("cleanup-complete\\n", encoding="ascii")
"""
            process = subprocess.Popen(
                [sys.executable, "-c", script, str(ready), str(cleaned)],
                cwd=Path(run.__file__).resolve().parent,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            try:
                deadline = time.monotonic() + 2
                while not ready.exists() and process.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.01)
                self.assertTrue(ready.exists(), "child did not install its signal handlers")
                run.stop_process_group(process, interrupt_timeout=0.1, terminate_timeout=2)
                self.assertEqual(cleaned.read_text(encoding="ascii"), "cleanup-complete\n")
                self.assertIsNotNone(process.returncode)
            finally:
                if process.poll() is None:
                    run.stop_process_group(process, interrupt_timeout=0.1, terminate_timeout=2)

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
        self.assertFalse(default_args.public_reader)
        self.assertEqual(run.guest_cookie_arguments(run.DEFAULT_SESSION_COOKIE_NAME), [])

        public_args = run.parser().parse_args(argv + ["--public-reader"])
        self.assertTrue(public_args.public_reader)
        run.validate_mode_options(public_args)
        self.assertEqual(
            run.guest_cookie_arguments(run.DEFAULT_SESSION_COOKIE_NAME, public_reader=True),
            ["--", "--public-reader"],
        )

        cookie_name = "private_reader_session_v20"
        canary_args = run.parser().parse_args(argv + ["--session-cookie-name", cookie_name])
        self.assertEqual(canary_args.session_cookie_name, cookie_name)
        self.assertTrue(run.valid_session_cookie_name(cookie_name))
        self.assertEqual(
            run.guest_cookie_arguments(cookie_name),
            ["--", "--session-cookie-name", cookie_name],
        )
        self.assertEqual(
            run.guest_cookie_arguments(cookie_name, public_reader=True),
            ["--", "--public-reader", "--session-cookie-name", cookie_name],
        )
        for invalid in ("", "reader; Path=/", "a" * 129, "עברית-cookie"):
            with self.subTest(cookie_name=invalid):
                self.assertFalse(run.valid_session_cookie_name(invalid))

    def test_public_reader_mode_is_separate_from_invitation_probes(self) -> None:
        argv = [
            "--guest", "guest", "--runner", "runner", "--admin", "admin",
            "--mint", "mint", "--uhyve", "uhyve", "--snapshot", "snapshot",
            "--manifest-sha256", "0" * 64, "--result-dir", "result", "--ack-lab", run.ACK,
            "--public-reader",
        ]
        secure_cookie = run.parser().parse_args(argv + ["--browser-secure-cookie"])
        android_probe = run.parser().parse_args(argv + ["--android-print-probe"])
        with self.assertRaisesRegex(run.HarnessError, "invitation-backed.*browser-secure-cookie"):
            run.validate_mode_options(secure_cookie)
        with self.assertRaisesRegex(run.HarnessError, "invitation-backed.*android-print-probe"):
            run.validate_mode_options(android_probe)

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

        public_recovered = {
            item["id"]: item
            for item in run.result_gates(run.VERIFIED_RESTART_GATES, public_reader=True)
        }
        self.assertEqual(public_recovered["restart-recovery"]["status"], "passed")
        self.assertEqual(
            public_recovered["restart-recovery"]["reason"],
            "verified after guest stop/start without a browser session in public mode",
        )

    def test_public_restart_probe_rechecks_anonymous_routes_without_a_session(self) -> None:
        requests: list[tuple[str, str, str]] = []
        fixtures = public_pwa_fixture()

        def public_get(path: str, label: str, content_type: str,
                       body_limit: int = 16 * 1024 * 1024) -> bytes:
            requests.append((path, label, content_type))
            try:
                return fixtures[path]
            except KeyError as error:
                raise AssertionError(f"unexpected public path: {path}") from error

        with (
            mock.patch.object(run, "public_reader_session_status", return_value=(204, "public")) as status,
            mock.patch.object(run, "public_get", side_effect=public_get),
        ):
            checks = run.verify_restarted_public_reader()

        status.assert_called_once_with()
        self.assertTrue(all(label.startswith("post-restart ") for _, label, _ in requests))
        self.assertIn("post-restart public session status without cookie: 204, access mode public", checks)
        self.assertIn("post-restart anonymous public PWA library: 200, digest matched", checks)
        self.assertIn("post-restart anonymous public work metadata: 200, digest matched", checks)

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
