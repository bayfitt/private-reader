#!/usr/bin/env python3
"""Boot the one-image Hermit backend with fresh, disposable lab identities.

The smoke runs in a new network namespace with one private TAP and no default
route, so Asterinas, host PDF workers, and public services cannot be reached.
It covers the browser session HTTP contract and pinned library reads. It does
not create a PDF; the PWA currently uses the browser print dialog.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import http.client
import stat
import subprocess
import sys
import tempfile
import time
from typing import Iterable


ACK = "I_CONFIRM_DISPOSABLE_ISOLATED_LAB"
GUEST_IP = "10.254.254.2"
GATEWAY_IP = "10.254.254.1"
READY_MARKERS = (
    b"reader-hermit: private browser HTTP ready at ",
)
PWA_SHELL_PATHS = (
    "/reader/index.html",
    "/reader/styles.css",
    "/reader/app.js",
    "/reader/sw.js",
    "/reader/manifest.webmanifest",
    "/reader/transliteration.wasm",
    "/reader/icons/reader-native.png",
    "/reader/fonts/hebrew.ttf",
    "/reader/fonts/hebrew-serif.ttf",
    "/reader/fonts/ezra-sil-sr.ttf",
    "/reader/fonts/ezra-sil.ttf",
    "/reader/fonts/regular.ttf",
    "/reader/fonts/latin-serif.ttf",
    "/reader/fonts/trope-sans.ttf",
    "/reader/fonts/trope-serif.ttf",
)
FAILURE_MARKERS = (
    b"Kernel panic",
    b"panicked at",
    b"startup or service failure",
    b"Reader hub failed",
)
GATE_REASONS = (
    ("browser-session-http-contract", "No browser invitation has been redeemed."),
    ("browser-invite-replay", "No browser invitation replay has been attempted."),
    ("authenticated-pinned-library-read", "No private catalog or passage has been fetched."),
    ("browser-secure-cookie", "No HTTPS browser has exercised the Secure cookie."),
    ("guest-seccomp", "The one-image entrypoint has no seccomp-ready marker; audit/install it before security acceptance."),
    ("android-enrollment", "The HTTP smoke does not run an Android Reader client."),
    ("android-invite-replay", "The HTTP smoke does not submit a WireGuard enrollment invite."),
    ("revocation", "No enrolled test device is available in this tier."),
    ("restart-recovery", "The process is stopped after the first boot; durable recovery is untested."),
    ("direct-wireguard-ipv4", "No encrypted Reader session is established."),
    ("direct-wireguard-ipv6", "The private boot network is IPv4-only."),
    ("nostr-endpoint-recovery", "No external test relay is reachable in this isolated namespace."),
    ("derp-fallback", "No external test relay is reachable in this isolated namespace."),
    ("tor-onion-reachability", "The isolated namespace has no egress route or Tor client."),
    ("uncached-passage-parity", "The smoke checks one authenticated HTTP passage, not PWA rendering or multi-section parity."),
    ("pdf-rendering-parity", "No PDF request is sent: the PWA print action uses window.print()."),
    ("fault-injection", "Storage, relay, and render failure injection is not part of boot smoke."),
    ("android-emulator", "No emulator is launched by this boot-only tier."),
    ("physical-arm64", "No physical device is attached to this isolated guest."),
    ("performance-benchmarks", "Boot-only evidence is not a benchmark."),
)
VERIFIED_HTTP_GATES = frozenset({
    "browser-session-http-contract",
    "browser-invite-replay",
    "authenticated-pinned-library-read",
})


class HarnessError(RuntimeError):
    pass


def require(condition: bool, message: str) -> None:
    if not condition:
        raise HarnessError(message)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def regular_file(path: Path, label: str, executable: bool = False) -> Path:
    require(not path.is_symlink(), f"{label} must not be a symlink")
    try:
        mode = path.stat().st_mode
    except OSError as error:
        raise HarnessError(f"cannot inspect {label}") from error
    require(stat.S_ISREG(mode), f"{label} must be a regular file")
    if executable:
        require(os.access(path, os.X_OK), f"{label} must be executable")
    return path.resolve(strict=True)


def validate_snapshot(directory: Path, expected_pin: str) -> tuple[Path, int]:
    require(re.fullmatch(r"[0-9a-f]{64}", expected_pin) is not None,
            "manifest SHA-256 must be 64 lowercase hexadecimal characters")
    require(not directory.is_symlink(), "snapshot directory must not be a symlink")
    require(directory.is_dir(), "snapshot directory is missing")
    directory = directory.resolve(strict=True)
    require(directory.stat().st_mode & 0o222 == 0,
            "snapshot directory must be read-only before guest mapping")
    manifest = regular_file(directory / "manifest.bin", "snapshot manifest")
    require(sha256(manifest) == expected_pin, "snapshot manifest digest does not match its pin")
    entries = list(directory.iterdir())
    shards = [entry for entry in entries if re.fullmatch(r"shard-[0-9]{6,8}\.rkyv", entry.name)]
    require(shards, "snapshot contains no catalog shards")
    require(len(entries) == len(shards) + 1, "snapshot contains an unexpected entry")
    for entry in [manifest, *shards]:
        require(not entry.is_symlink() and entry.is_file(), "snapshot entries must be regular files")
        require(entry.stat().st_mode & 0o222 == 0,
                "snapshot entries must be read-only before guest mapping")
    return directory, len(shards)


def validate_ack(value: str) -> None:
    require(value == ACK, f"pass --ack-lab {ACK} to confirm disposable state")


def private_new_directory(path: Path) -> Path:
    require(not path.exists() and not path.is_symlink(), "result directory must be new")
    path.mkdir(mode=0o700, parents=False)
    os.chmod(path, 0o700)
    require(stat.S_IMODE(path.stat().st_mode) == 0o700,
            "result directory must have mode 0700")
    return path.resolve(strict=True)


def clean_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "LC_ALL": "C"}
    if extra:
        env.update(extra)
    return env


def run_private(argv: Iterable[str | Path], label: str, *, cwd: Path | None = None,
                extra_env: dict[str, str] | None = None, timeout: int = 90) -> str:
    command = [str(item) for item in argv]
    try:
        result = subprocess.run(
            command,
            cwd=cwd,
            env=clean_env(extra_env),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise HarnessError(f"disposable fixture step failed: {label}") from error
    require(result.returncode == 0, f"disposable fixture step failed: {label}")
    try:
        return result.stdout.decode("utf-8").strip()
    except UnicodeDecodeError as error:
        raise HarnessError(f"disposable fixture step returned invalid output: {label}") from error


def fresh_state_root(work: Path) -> Path:
    """Refuse any pre-existing state tree; tests may only create new state."""
    state = work / "state"
    require(not state.exists() and not state.is_symlink(),
            "refusing existing/imported state; this harness creates fresh disposable state only")
    state.mkdir(mode=0o700)
    return state


def create_fresh_state(work: Path, admin: Path, mint: Path) -> tuple[Path, Path]:
    """Create new role keys and one test invite; never imports user state."""
    state = fresh_state_root(work)
    broker = state / "reader"
    hub = broker / "hub"
    run_private([admin, "init", broker], "initialize fresh broker")
    hub_key = run_private([admin, "hub-init", hub], "create fresh WireGuard hub keys")
    root_seed = work / "invite-root"
    discovery_seed = work / "discovery.auth"
    run_private([mint, "new-root", root_seed], "create fresh lab invitation root")
    discovery = run_private([mint, "new-discovery", discovery_seed],
                            "create fresh lab discovery key")
    require(hub_key.startswith("nodekey:") and len(hub_key) == 72,
            "fresh hub identity has an unexpected format")
    require(discovery.startswith("descriptor:x25519:") and len(discovery) <= 96,
            "fresh discovery identity has an unexpected format")

    config = {
        "hub_key": hub_key,
        "endpoint": f"{GUEST_IP}:51820",
        "sync_bind": f"{GUEST_IP}:9000",
        "sync_hub": f"{GUEST_IP}:51820",
        "discovery": [discovery],
    }
    config_path = broker / "config.json"
    fd = os.open(config_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as output:
        output.write((json.dumps(config, separators=(",", ":")) + "\n").encode())
        output.flush()
        os.fsync(output.fileno())

    run_private([admin, "pair-hub", broker, hub], "pair fresh lab broker and hub")
    run_private([admin, "check-pair", broker, hub], "verify fresh role pairing")
    run_private([admin, "provision-onion", broker], "provision fresh offline onion identity")
    browser_invite = work / "browser-invite.code"
    run_private(
        [admin, "e2e-support", "issue-browser", broker, browser_invite,
         "--ack-lab", ACK],
        "issue one disposable browser invitation",
        extra_env={"READER_HERMIT_E2E_NETNS": "1"},
    )
    invitation = work / "invite"
    run_private([mint, "issue", admin, broker, root_seed, "1", invitation,
                 f"{GUEST_IP}:51820"], "issue one test invitation")
    bundle = invitation / "bootstrap.json"
    require(bundle.is_file() and not bundle.is_symlink(), "fresh test invitation was not created")
    run_private([mint, "check", bundle], "verify fresh test invitation")
    run_private([admin, "check", broker], "verify fresh guest broker state")
    run_private([admin, "pack-raw", broker, state / "reader.slots"],
                "create fresh durable state image")
    require((state / "reader.slots").is_file(), "fresh durable state image is missing")
    require(stat.S_IMODE(state.stat().st_mode) == 0o700
            and stat.S_IMODE(broker.stat().st_mode) == 0o700,
            "fresh state directories must have mode 0700")
    return state, browser_invite


def configure_private_network(tap: str) -> None:
    ip = shutil.which("ip")
    require(ip is not None, "iproute2 is required in the isolated namespace")
    routes = run_private([ip, "route", "show", "default"], "inspect private namespace routes")
    require(not routes, "isolated namespace unexpectedly has a default route")
    run_private([ip, "link", "set", "lo", "up"], "enable isolated loopback")
    existing = run_private([ip, "-o", "link", "show"], "inspect isolated interfaces")
    require(not re.search(rf"\b{re.escape(tap)}\b", existing), "private TAP name already exists")
    run_private([ip, "tuntap", "add", "dev", tap, "mode", "tap"], "create isolated TAP")
    run_private([ip, "addr", "add", f"{GATEWAY_IP}/30", "dev", tap], "address isolated TAP")
    run_private([ip, "link", "set", "dev", tap, "up"], "bring isolated TAP up")
    routes = run_private([ip, "route", "show", "default"], "recheck private namespace routes")
    require(not routes, "isolated namespace acquired a default route")


def wait_for_boot(process: subprocess.Popen[bytes], log_path: Path, timeout: int) -> bytes:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            log = log_path.read_bytes()
        except FileNotFoundError:
            log = b""
        if any(marker in log for marker in FAILURE_MARKERS):
            raise HarnessError("Hermit guest reported a startup failure; see private serial.log")
        if all(marker in log for marker in READY_MARKERS):
            return log
        if process.poll() is not None:
            raise HarnessError("Uhyve exited before all boot markers appeared; see private serial.log")
        time.sleep(0.25)
    raise HarnessError("Hermit guest did not reach all boot markers before timeout")


def verify_http_routes() -> list[str]:
    """Verify the sole production listener serves the public PWA shell."""
    checks: list[str] = []
    for path, expected_status, expected_location in (
        ("/", 302, "/reader/"),
        ("/reader/", 200, None),
    ):
        connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
        try:
            connection.request("GET", path, headers={"Host": "reader.test"})
            response = connection.getresponse()
            body = response.read(16 * 1024 * 1024 + 1)
            require(response.status == expected_status,
                    f"HTTP {path} returned {response.status}, expected {expected_status}")
            require(len(body) <= 16 * 1024 * 1024,
                    f"HTTP {path} response exceeded the smoke-test limit")
            if expected_location is not None:
                require(response.getheader("Location") == expected_location,
                        "HTTP root did not redirect to the PWA shell")
            if path == "/reader/":
                require(response.getheader("Content-Type", "").startswith("text/html"),
                        "PWA shell did not return HTML")
            checks.append(f"HTTP GET {path}: {expected_status}")
        except (OSError, http.client.HTTPException) as error:
            raise HarnessError(f"could not verify guest HTTP route {path}") from error
        finally:
            connection.close()

    for path in PWA_SHELL_PATHS:
        connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
        try:
            connection.request("GET", path, headers={"Host": "reader.test"})
            response = connection.getresponse()
            body = response.read(16 * 1024 * 1024 + 1)
            require(response.status == 200,
                    f"PWA shell asset {path} returned {response.status}, expected 200")
            require(len(body) <= 16 * 1024 * 1024,
                    f"PWA shell asset {path} exceeded the smoke-test limit")
            checks.append(f"HTTP GET {path}: 200")
        except (OSError, http.client.HTTPException) as error:
            raise HarnessError(f"could not verify PWA shell asset {path}") from error
        finally:
            connection.close()

    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
    try:
        connection.request(
            "POST",
            "/api/print/v1/render",
            body=b"{}",
            headers={
                "Host": "reader.test",
                "Content-Type": "application/json",
            },
        )
        response = connection.getresponse()
        response.read(1)
        require(response.status == 401,
                "PDF render route did not reject a request without a Reader session")
        checks.append("HTTP POST /api/print/v1/render without session: 401")
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not verify protected PDF render route") from error
    finally:
        connection.close()

    return checks


def read_private_browser_invite(path: Path) -> str:
    require(not path.is_symlink(), "browser invitation must not be a symlink")
    try:
        metadata = path.stat()
    except OSError as error:
        raise HarnessError("disposable browser invitation is missing") from error
    require(stat.S_ISREG(metadata.st_mode), "browser invitation must be a regular file")
    require(stat.S_IMODE(metadata.st_mode) == 0o600,
            "browser invitation must have mode 0600")
    require(metadata.st_size <= 256, "browser invitation file exceeds its limit")
    try:
        value = path.read_text(encoding="ascii").strip()
    except (OSError, UnicodeError) as error:
        raise HarnessError("disposable browser invitation could not be read") from error
    require(re.fullmatch(r"browser-invite-[0-9a-f]{64}", value) is not None,
            "disposable browser invitation has an invalid format")
    return value


def browser_session_exchange(invitation: str, session_id: str, session_secret: str) -> str:
    body = json.dumps({
        "invitation": invitation,
        "session_id": session_id,
        "session_secret": session_secret,
    }, separators=(",", ":")).encode("ascii")
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
    try:
        connection.request(
            "POST",
            "/api/private-reader/web/session",
            body=body,
            headers={
                "Host": "reader.test",
                "Accept": "application/json",
                "Content-Type": "application/json",
            },
        )
        response = connection.getresponse()
        response.read(1)
        cookie = response.getheader("Set-Cookie")
        require(response.status == 204,
                f"browser session exchange returned {response.status}, expected 204")
        require(
            cookie is not None
            and all(flag in cookie for flag in ("Path=/", "Secure", "HttpOnly", "SameSite=Strict")),
            "browser session cookie is missing its required security attributes",
        )
        match = re.match(
            r"^private_reader_session=(browser-session-[0-9a-f]{64})(?:;|$)",
            cookie or "",
        )
        require(match is not None, "browser session exchange did not set a valid session cookie")
        return match.group(1)
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not redeem disposable browser invitation") from error
    finally:
        connection.close()


def authenticated_get(path: str, cookie: str, label: str,
                      content_type: str, body_limit: int = 16 * 1024 * 1024) -> bytes:
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=10)
    try:
        connection.request(
            "GET",
            path,
            headers={
                "Host": "reader.test",
                "Accept": content_type,
                "Cookie": f"private_reader_session={cookie}",
            },
        )
        response = connection.getresponse()
        body = response.read(body_limit + 1)
        require(response.status == 200,
                f"authenticated {label} returned {response.status}, expected 200")
        require(response.getheader("Content-Type", "").split(";", 1)[0] == content_type,
                f"authenticated {label} returned an unexpected content type")
        require(0 < len(body) <= body_limit,
                f"authenticated {label} response is empty or exceeds its limit")
        return body
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError(f"could not fetch authenticated {label}") from error
    finally:
        connection.close()


def browser_session_status(cookie: str) -> int:
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
    try:
        connection.request(
            "GET",
            "/api/private-reader/web/session",
            headers={"Host": "reader.test", "Cookie": f"private_reader_session={cookie}"},
        )
        response = connection.getresponse()
        response.read(1)
        return response.status
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not verify browser session status") from error
    finally:
        connection.close()


def verify_authenticated_browser_routes(invite_path: Path) -> list[str]:
    invitation = read_private_browser_invite(invite_path)
    session_id = secrets.token_hex(16)
    session_secret = secrets.token_hex(32)
    cookie = browser_session_exchange(invitation, session_id, session_secret)
    require(browser_session_status(cookie) == 204,
            "redeemed browser session did not return 204")

    catalog = authenticated_get(
        "/api/catalog.json", cookie, "pinned catalog", "application/json")
    try:
        catalog_root = json.loads(catalog)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError("authenticated pinned catalog is not valid JSON") from error
    require(catalog_root.get("schema") == 1 and catalog_root.get("kind") == "root",
            "authenticated pinned catalog root has an invalid shape")

    library = authenticated_get(
        "/library-data.js", cookie, "PWA library", "application/javascript")
    require(library.startswith(b"var DJANGO_DATA_VARS = ") and library.rstrip().endswith(b";"),
            "authenticated PWA library response has an invalid shape")

    passage = authenticated_get(
        "/api/v3/texts/Genesis%201%3A1?version=hebrew&version=english",
        cookie,
        "real passage",
        "application/json",
        body_limit=2 * 1024 * 1024,
    )
    try:
        passage_value = json.loads(passage)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError("authenticated real passage is not valid JSON") from error
    require(
        isinstance(passage_value, dict)
        and isinstance(passage_value.get("versions"), list)
        and bool(passage_value["versions"]),
        "authenticated real passage response has no text versions",
    )

    replay_id = secrets.token_hex(16)
    replay_secret = secrets.token_hex(32)
    replay_body = json.dumps({
        "invitation": invitation,
        "session_id": replay_id,
        "session_secret": replay_secret,
    }, separators=(",", ":")).encode("ascii")
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
    try:
        connection.request(
            "POST",
            "/api/private-reader/web/session",
            body=replay_body,
            headers={"Host": "reader.test", "Content-Type": "application/json"},
        )
        response = connection.getresponse()
        response.read(1)
        require(response.status == 401,
                f"browser invite replay returned {response.status}, expected 401")
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not verify browser invite replay rejection") from error
    finally:
        connection.close()
    require(browser_session_status(cookie) == 204,
            "browser invite replay changed the original session")
    return [
        "browser session POST/GET contract: 204",
        "authenticated pinned catalog: 200 application/json",
        "authenticated PWA library: 200 application/javascript",
        "authenticated real passage: 200 application/json",
        "browser invite replay with a different session secret: 401",
    ]


def stop_process_group(process: subprocess.Popen[bytes]) -> None:
    if process.poll() is not None:
        return
    try:
        os.killpg(process.pid, signal.SIGINT)
        process.wait(timeout=12)
        return
    except (ProcessLookupError, subprocess.TimeoutExpired):
        pass
    try:
        os.killpg(process.pid, signal.SIGTERM)
        process.wait(timeout=5)
        return
    except (ProcessLookupError, subprocess.TimeoutExpired):
        pass
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait(timeout=5)


def result_gates(passed: Iterable[str] = ()) -> list[dict[str, str]]:
    passed_ids = set(passed)
    return [
        {
            "id": gate,
            "status": "passed" if gate in passed_ids else "not_run",
            "reason": "verified by the isolated HTTP smoke" if gate in passed_ids else why,
        }
        for gate, why in GATE_REASONS
    ]


def unrun_gate_count(passed: Iterable[str] = ()) -> int:
    return sum(item["status"] == "not_run" for item in result_gates(passed))


def run_boot(args: argparse.Namespace) -> int:
    validate_ack(args.ack_lab)
    require(os.geteuid() == 0, "isolated Uhyve acceptance requires root for a private network namespace")
    require(Path("/dev/kvm").exists() and os.access("/dev/kvm", os.R_OK | os.W_OK),
            "read-write /dev/kvm access is required")
    guest = regular_file(args.guest, "Hermit guest ELF", executable=True)
    runner = regular_file(args.runner, "Hermit Uhyve runner", executable=True)
    admin = regular_file(args.admin, "host headscale_mini admin binary", executable=True)
    mint = regular_file(args.mint, "host Reader mint binary", executable=True)
    uhyve = regular_file(args.uhyve, "Uhyve executable", executable=True)
    snapshot, shard_count = validate_snapshot(args.snapshot, args.manifest_sha256)

    if os.environ.get("READER_HERMIT_E2E_NETNS") != "1":
        unshare = shutil.which("unshare")
        require(unshare is not None, "util-linux unshare is required for isolation")
        child_env = clean_env({"READER_HERMIT_E2E_NETNS": "1"})
        command = [unshare, "--net", "--", sys.executable, str(Path(__file__).resolve()), *sys.argv[1:]]
        try:
            return subprocess.run(command, env=child_env, stdin=subprocess.DEVNULL, check=False).returncode
        except OSError as error:
            raise HarnessError("could not enter an isolated network namespace") from error

    result_dir = private_new_directory(args.result_dir)
    tap = "rhe2e" + os.urandom(3).hex()
    require(len(tap) <= 15, "generated TAP name is too long")
    configure_private_network(tap)

    with tempfile.TemporaryDirectory(prefix="reader-hermit-e2e-", dir="/tmp") as temp:
        work = Path(temp)
        os.chmod(work, 0o700)
        state, browser_invite = create_fresh_state(work, admin, mint)
        # Hermit Uhyve cannot mkdir through the guest mapping. The host-side
        # fixture must provision nested durable parents before the first boot.
        required_state_dirs = (
            state / "reader" / "hub",
            state / "reader" / "arti" / "keystore",
        )
        require(
            all(path.is_dir() and not path.is_symlink() for path in required_state_dirs),
            "fresh mapped state is missing a pre-provisioned nested directory",
        )
        pending_dir = state / "reader" / "recovery-probe"
        pending_dir.mkdir(mode=0o700)
        uncommitted_files = (
            state / "reader" / "uncommitted-recovery-probe",
            pending_dir / "pending.key.new",
            pending_dir / "pending.key.lock",
        )
        for pending_file in uncommitted_files:
            pending_file.write_bytes(b"disposable, uncommitted recovery probe")
        serial = result_dir / "serial.log"
        serial_fd = os.open(serial, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        command = [
            str(runner), str(guest),
            "--storage-dir", str(snapshot),
            "--state-dir", str(state),
            "--manifest-sha256", args.manifest_sha256,
            "--tap", tap,
            "--ip", GUEST_IP,
            "--prefix", "30",
            "--gateway", GATEWAY_IP,
            "--memory", args.memory,
            "--cpus", str(args.cpus),
        ]
        with os.fdopen(serial_fd, "wb", buffering=0) as output:
            process = subprocess.Popen(
                command,
                env=clean_env({"UHYVE_BIN": str(uhyve)}),
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            try:
                wait_for_boot(process, serial, args.timeout)
                http_checks = verify_http_routes()
                http_checks.extend(verify_authenticated_browser_routes(browser_invite))
                time.sleep(args.stability_seconds)
                require(process.poll() is None,
                        "Hermit guest stopped after reporting readiness; see private serial.log")
            finally:
                stop_process_group(process)
        require(
            all(not path.exists() for path in uncommitted_files),
            "Hermit recovery left files absent from the last committed state slot",
        )
        http_checks.append("boot recovery removed uncommitted and filtered temporary state files")

    report = {
        "schema": "reader-hermit-e2e-http/v1",
        "result": "http_smoke_pass",
        "guest_elf_sha256": sha256(guest),
        "uhyve_sha256": sha256(uhyve),
        "snapshot_manifest_sha256": args.manifest_sha256,
        "snapshot_shards": shard_count,
        "network_isolation": {
            "private_network_namespace": True,
            "default_route": False,
            "asterinas_and_host_services_reachable": False,
            "asterinas_reachable": False,
            "host_renderer_reachable": False,
            "public_egress": False,
            "guest_ipv4": GUEST_IP,
            "tap": tap,
        },
        "fallbacks_invoked": {
            "asterinas": False,
            "host_renderer": False,
        },
        "fresh_test_state": True,
        "checks_passed": [
            "fresh disposable broker and test invitation state created",
            "test invitation and role pairing validated before boot",
            "Hermit verified the pinned read-only catalog and opened its HTTP-only listener",
            *http_checks,
            "guest remained running through the configured stability interval",
            "only the supplied Hermit Uhyve runner was launched; no Asterinas or host renderer fallback was invoked",
        ],
        "gates": result_gates(VERIFIED_HTTP_GATES),
    }
    report_path = result_dir / "result.json"
    fd = os.open(report_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as output:
        json.dump(report, output, indent=2)
        output.write("\n")
        output.flush()
        os.fsync(output.fileno())
    print(f"Hermit boot smoke passed; private evidence: {result_path_label(report_path)}")
    print(f"Acceptance gates still unrun: {unrun_gate_count(VERIFIED_HTTP_GATES)}")
    return 0


def result_path_label(path: Path) -> str:
    # Keep the private filesystem location out of log output, which could be
    # copied into public test records by a caller.
    return path.name


def parser() -> argparse.ArgumentParser:
    command = argparse.ArgumentParser(description=__doc__)
    command.add_argument("--guest", type=Path, required=True, help="built reader-hermit ELF")
    command.add_argument("--runner", type=Path, required=True, help="deploy/uhyve/run.sh")
    command.add_argument("--admin", type=Path, required=True,
                         help="host headscale_mini binary with arti-probe feature")
    command.add_argument("--mint", type=Path, required=True, help="host reader-android mint binary")
    command.add_argument("--uhyve", type=Path, required=True, help="Uhyve executable")
    command.add_argument("--snapshot", type=Path, required=True, help="read-only Reader snapshot")
    command.add_argument("--manifest-sha256", required=True, help="lowercase SHA-256 pin")
    command.add_argument("--result-dir", type=Path, required=True,
                         help="new private directory for serial.log and result.json")
    command.add_argument("--ack-lab", required=True,
                         help=f"required explicit confirmation: {ACK}")
    command.add_argument("--timeout", type=int, default=120,
                         help="seconds to wait for Hermit startup markers")
    command.add_argument("--stability-seconds", type=int, default=10,
                         help="seconds the ready guest must remain alive")
    command.add_argument("--memory", default="512MiB")
    command.add_argument("--cpus", type=int, default=1)
    return command


def main() -> int:
    args = parser().parse_args()
    try:
        require(args.timeout > 0 and args.stability_seconds >= 0,
                "timeout must be positive and stability interval nonnegative")
        require(args.cpus > 0, "CPU count must be positive")
        return run_boot(args)
    except HarnessError as error:
        print(f"Hermit E2E refused/failed: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
