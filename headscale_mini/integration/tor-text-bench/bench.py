#!/usr/bin/env python3
"""Small, isolated Reader-over-Tor payload benchmark."""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import math
import os
import re
import select
import shutil
import signal
import socket
import statistics
import struct
import subprocess
import secrets
import tempfile
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any


ROOT = Path(__file__).resolve().parents[3]
HERE = Path(__file__).resolve().parent
SNAPSHOT = ROOT / "reader-hermit-pilot/target/hermit-reader-integration/reader-api-snapshot-v2"
GOLDEN = ROOT / "reader-hermit-pilot/target/hermit-reader-integration/released-api-parity/linux-golden-v2.json"
TARGET_DIR = ROOT / "reader-hermit-pilot/target/hermit-reader-integration/cargo"
EXTRACTOR = TARGET_DIR / "debug/tor-text-extract"

FIRST_ID = "genesis-editions"
WARM_IDS = [
    "genesis-editions",
    "genesis-dynamic-section",
    "berakhot-editions",
    "berakhot-commentary",
    "genesis-word-proof",
    "berakhot-word-proof",
]
CATALOG_ROOT_ID = "catalog-root"
CATALOG_CHILD_ID = "catalog-child"
ONION_RE = re.compile(r"^[a-z2-7]{56}\.onion$")
POLL_SECONDS = 0.25


class BenchError(RuntimeError):
    pass


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def private_mkdir(path: Path) -> None:
    path.mkdir(mode=0o700, parents=True, exist_ok=False)
    os.chmod(path, 0o700)


def write_private(path: Path, value: str) -> None:
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    fd = os.open(path, flags, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as stream:
        stream.write(value)
        stream.flush()
        os.fsync(stream.fileno())
    os.chmod(path, 0o600)


def percentile(values: list[float], pct: float) -> float:
    """Nearest-rank percentile, with a one-based rank rounded upward."""
    ordered = sorted(values)
    rank = max(1, math.ceil(pct * len(ordered)))
    return ordered[rank - 1]


def timing_summary(values: list[float]) -> dict[str, Any]:
    return {
        "samples": len(values),
        "min_ms": round(min(values), 2),
        "p50_ms": round(statistics.median(values), 2),
        "p95_ms": round(percentile(values, 0.95), 2),
        "max_ms": round(max(values), 2),
        "percentile_method": "nearest-rank",
    }


def read_meminfo() -> dict[str, int]:
    values: dict[str, int] = {}
    try:
        for line in Path("/proc/meminfo").read_text(encoding="ascii").splitlines():
            name, sep, rest = line.partition(":")
            if not sep or name not in {"MemAvailable", "SwapFree"}:
                continue
            values[name] = int(rest.strip().split()[0])
    except (OSError, ValueError, IndexError):
        pass
    return values


def read_rss_kib(pid: int) -> int | None:
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="ascii").splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1])
    except (OSError, ValueError, IndexError):
        return None
    return None


class ResourceMonitor:
    def __init__(self, processes: list[tuple[str, subprocess.Popen[bytes]]]):
        self.processes = processes
        self.peak_rss_kib: dict[str, int] = {}
        self.stop_event = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True, name="tor-text-resources")

    def start(self) -> None:
        self.thread.start()

    def _run(self) -> None:
        while not self.stop_event.wait(1.0):
            for name, process in list(self.processes):
                value = read_rss_kib(process.pid)
                if value is not None:
                    self.peak_rss_kib[name] = max(value, self.peak_rss_kib.get(name, 0))

    def finish(self) -> dict[str, int]:
        for name, process in list(self.processes):
            value = read_rss_kib(process.pid)
            if value is not None:
                self.peak_rss_kib[name] = max(value, self.peak_rss_kib.get(name, 0))
        self.stop_event.set()
        if self.thread.is_alive():
            self.thread.join(timeout=2)
        return dict(sorted(self.peak_rss_kib.items()))


def load_golden(path: Path) -> tuple[dict[str, dict[str, Any]], str, dict[str, Any]]:
    if not path.is_file():
        raise BenchError(f"golden reference not found: {path}")
    raw = path.read_bytes()
    document = json.loads(raw)
    rows = document.get("results")
    if not isinstance(rows, list):
        raise BenchError("golden reference has no results list")
    by_id = {row.get("id"): row for row in rows if isinstance(row, dict)}
    required = set(WARM_IDS + [CATALOG_ROOT_ID, CATALOG_CHILD_ID])
    missing = sorted(required - set(by_id))
    if missing:
        raise BenchError(f"golden reference is missing route IDs: {', '.join(missing)}")
    for route_id in required:
        row = by_id[route_id]
        if row.get("status") != 200 or row.get("expected_status") != 200:
            raise BenchError(f"golden route {route_id} is not an expected HTTP 200")
    return by_id, sha256(raw), document


def extract_payloads(extractor: Path, snapshot: Path, targets: list[str]) -> list[bytes]:
    if not extractor.is_file() or not os.access(extractor, os.X_OK):
        raise BenchError(
            "body extractor is not built; use the Cargo command in this directory's README"
        )
    completed = subprocess.run(
        [str(extractor), str(snapshot), *targets],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
        timeout=120,
    )
    if completed.returncode != 0:
        detail = completed.stderr.decode("utf-8", "replace")[-800:]
        detail = re.sub(r"/[^\s]+/tor-text-[^/\s]+", "[temporary directory]", detail)
        raise BenchError(f"snapshot extraction failed (exit {completed.returncode}): {detail}")
    stream = memoryview(completed.stdout)
    offset = 0
    payloads: list[bytes] = []
    for index in range(len(targets)):
        if len(stream) - offset < 4:
            raise BenchError(f"extractor output ended before response {index}")
        length = struct.unpack_from(">I", stream, offset)[0]
        offset += 4
        if len(stream) - offset < length:
            raise BenchError(f"extractor response {index} is truncated")
        payloads.append(bytes(stream[offset : offset + length]))
        offset += length
    if offset != len(stream):
        raise BenchError("extractor output has trailing bytes")
    return payloads


def check_golden_body(route_id: str, target: str, body: bytes, row: dict[str, Any]) -> None:
    expected_target = row.get("target")
    if target != expected_target:
        raise BenchError(f"golden target changed for {route_id}")
    if len(body) != row.get("body_bytes") or sha256(body) != row.get("body_sha256"):
        raise BenchError(f"local snapshot body does not match golden hash for {route_id}")


def choose_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


def tail(path: Path, line_count: int = 16) -> str:
    try:
        lines = path.read_text(encoding="utf-8", errors="replace").splitlines()[-line_count:]
    except OSError:
        return ""
    value = "\n".join(lines)
    value = re.sub(r"\b[a-z2-7]{56}\.onion\b", "[test onion]", value)
    value = re.sub(r"/tmp/tor-text-[^/\s]+", "[temporary directory]", value)
    value = re.sub(r"\b[0-9a-fA-F]{64}\b", "[identifier]", value)
    return value[-1600:]


class TorProcess:
    def __init__(self, name: str, torrc: Path, log: Path, stderr: Path):
        self.name = name
        self.torrc = torrc
        self.log = log
        self.stderr_path = stderr
        stderr_fd = os.open(stderr, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        self.stderr_stream = os.fdopen(stderr_fd, "ab", buffering=0)
        self.started = time.perf_counter()
        self.process = subprocess.Popen(
            ["tor", "--defaults-torrc", "/dev/null", "-f", str(torrc)],
            stdin=subprocess.DEVNULL,
            stdout=self.stderr_stream,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )

    def wait_bootstrap(self, timeout_seconds: float) -> float:
        deadline = time.monotonic() + timeout_seconds
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                details = tail(self.log) or tail(self.stderr_path)
                raise BenchError(f"{self.name} Tor exited before bootstrap:\n{details}")
            try:
                value = self.log.read_text(encoding="utf-8", errors="replace")
            except OSError:
                value = ""
            if "Bootstrapped 100%" in value:
                return (time.perf_counter() - self.started) * 1000
            time.sleep(POLL_SECONDS)
        details = tail(self.log) or tail(self.stderr_path)
        raise BenchError(f"{self.name} Tor bootstrap timed out:\n{details}")

    def stop(self) -> None:
        try:
            if self.process.poll() is None:
                self.process.send_signal(signal.SIGTERM)
                try:
                    self.process.wait(timeout=12)
                except subprocess.TimeoutExpired:
                    self.process.kill()
                    self.process.wait(timeout=5)
        finally:
            try:
                self.stderr_stream.close()
            except OSError:
                pass


class TorControl:
    def __init__(self, sock: socket.socket):
        self.sock = sock
        self.buffer = bytearray()
        self.uploaded = 0

    def _read_line(self, timeout: float) -> bytes:
        deadline = time.monotonic() + timeout
        while True:
            sep = self.buffer.find(b"\n")
            if sep >= 0:
                line = bytes(self.buffer[: sep + 1]).rstrip(b"\r\n")
                del self.buffer[: sep + 1]
                return line
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Tor control response timed out")
            readable, _, _ = select.select([self.sock], [], [], remaining)
            if not readable:
                raise TimeoutError("Tor control response timed out")
            chunk = self.sock.recv(4096)
            if not chunk:
                raise BenchError("Tor control connection closed")
            self.buffer.extend(chunk)
            if len(self.buffer) > 64 * 1024:
                raise BenchError("Tor control line exceeded the size limit")

    def _event(self, line: bytes) -> None:
        pieces = line.split()
        if len(pieces) >= 3 and pieces[0] == b"650" and pieces[1] == b"HS_DESC":
            if pieces[2] == b"UPLOADED":
                self.uploaded += 1

    def command(self, value: str, timeout: float = 5.0) -> list[bytes]:
        self.sock.sendall(value.encode("ascii") + b"\r\n")
        lines: list[bytes] = []
        deadline = time.monotonic() + timeout
        while True:
            line = self._read_line(max(0.01, deadline - time.monotonic()))
            if line.startswith(b"650 "):
                self._event(line)
                continue
            lines.append(line)
            if len(line) >= 4 and line[:3] != b"250":
                raise BenchError("Tor control command was rejected")
            if len(line) >= 4 and line[:3] == b"250" and line[3:4] == b" ":
                return lines

    @classmethod
    def connect(cls, port: int, cookie_path: Path, process: subprocess.Popen[bytes]) -> "TorControl":
        deadline = time.monotonic() + 20
        last_error: Exception | None = None
        while time.monotonic() < deadline:
            if process.poll() is not None:
                raise BenchError("hidden-service Tor exited before its control port opened")
            try:
                cookie = cookie_path.read_bytes()
                if len(cookie) != 32:
                    raise OSError("unexpected Tor control cookie size")
                if cookie_path.stat().st_mode & 0o077:
                    raise OSError("Tor control cookie is not private")
                sock = socket.create_connection(("127.0.0.1", port), timeout=2)
                sock.setblocking(False)
                control = cls(sock)
                sock.setblocking(True)
                control.command("PROTOCOLINFO 1")
                control.command("AUTHENTICATE " + cookie.hex())
                control.command("SETEVENTS HS_DESC")
                sock.setblocking(False)
                return control
            except (OSError, TimeoutError, BenchError) as error:
                last_error = error
                time.sleep(0.2)
        raise BenchError(f"Tor control port did not become ready: {last_error}")

    def wait_for_upload(self, timeout_seconds: float, process: subprocess.Popen[bytes]) -> int:
        deadline = time.monotonic() + timeout_seconds
        while time.monotonic() < deadline:
            if process.poll() is not None:
                raise BenchError("hidden-service Tor exited before publishing its descriptor")
            if self.uploaded:
                return self.uploaded
            try:
                line = self._read_line(min(0.5, max(0.01, deadline - time.monotonic())))
            except TimeoutError:
                continue
            self._event(line)
        raise BenchError("hidden-service descriptor upload timed out")

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


def make_torrc(
    *,
    state_dir: Path,
    log_path: Path,
    socks_port: int | None = None,
    control_port: int | None = None,
    control_cookie: Path | None = None,
    hidden_service_dir: Path | None = None,
    backend_port: int | None = None,
) -> Path:
    private_mkdir(state_dir)
    lines = [
        f"DataDirectory {state_dir}",
        "RunAsDaemon 0",
        "ClientOnly 1",
        "AvoidDiskWrites 1",
        "SafeLogging 1",
        f"Log notice file {log_path}",
    ]
    if socks_port is not None:
        lines.extend([f"SocksPort 127.0.0.1:{socks_port}", "SafeSocks 1"])
    else:
        lines.append("SocksPort 0")
    if control_port is not None and control_cookie is not None:
        lines.extend(
            [
                f"ControlPort 127.0.0.1:{control_port}",
                "CookieAuthentication 1",
                f"CookieAuthFile {control_cookie}",
            ]
        )
    else:
        lines.append("ControlPort 0")
    if hidden_service_dir is not None and backend_port is not None:
        private_mkdir(hidden_service_dir)
        lines.extend(
            [
                f"HiddenServiceDir {hidden_service_dir}",
                "HiddenServiceVersion 3",
                f"HiddenServicePort 80 127.0.0.1:{backend_port}",
            ]
        )
    path = state_dir.parent / f"{state_dir.name}.torrc"
    write_private(path, "\n".join(lines) + "\n")
    return path


class BodyServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, payloads: dict[str, bytes], bearer_token: str):
        self.payloads = payloads
        self.bearer_token = bearer_token
        self.request_counts: dict[str, int] = {target: 0 for target in payloads}
        self.not_found_count = 0
        self.count_lock = threading.Lock()
        super().__init__(("127.0.0.1", 0), BodyHandler)


class BodyHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "ReaderTorBench/1"
    sys_version = ""

    def do_GET(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler API
        server = self.server
        assert isinstance(server, BodyServer)
        expected_auth = f"Bearer {server.bearer_token}"
        supplied_auth = self.headers.get("Authorization", "")
        if not hmac.compare_digest(supplied_auth, expected_auth):
            with server.count_lock:
                server.not_found_count += 1
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            return
        body = server.payloads.get(self.path)
        if body is None:
            with server.count_lock:
                server.not_found_count += 1
            body = b""
            status = 404
        else:
            with server.count_lock:
                server.request_counts[self.path] += 1
            status = 200
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "keep-alive")
        self.end_headers()
        if body:
            self.wfile.write(body)

    def log_message(self, format: str, *args: object) -> None:
        return


class SocketReader:
    def __init__(self, sock: socket.socket):
        self.sock = sock
        self.buffer = bytearray()

    def _fill(self, needed: int) -> None:
        while len(self.buffer) < needed:
            chunk = self.sock.recv(max(4096, needed - len(self.buffer)))
            if not chunk:
                raise BenchError("onion HTTP connection closed before the body completed")
            self.buffer.extend(chunk)

    def line(self, limit: int = 64 * 1024) -> bytes:
        while True:
            end = self.buffer.find(b"\r\n")
            if end >= 0:
                line = bytes(self.buffer[:end])
                del self.buffer[: end + 2]
                return line
            if len(self.buffer) > limit:
                raise BenchError("HTTP header line exceeded the size limit")
            self._fill(len(self.buffer) + 1)

    def exact(self, length: int) -> bytes:
        self._fill(length)
        body = bytes(self.buffer[:length])
        del self.buffer[:length]
        return body


def recv_exact(sock: socket.socket, size: int) -> bytes:
    chunks = bytearray()
    while len(chunks) < size:
        chunk = sock.recv(size - len(chunks))
        if not chunk:
            raise BenchError("Tor SOCKS handshake ended early")
        chunks.extend(chunk)
    return bytes(chunks)


class OnionHTTPClient:
    def __init__(self, socks_port: int, onion: str, bearer_token: str):
        self.socks_port = socks_port
        self.onion = onion
        self.bearer_token = bearer_token
        self.sock: socket.socket | None = None
        self.reader: SocketReader | None = None
        self.connection_count = 0

    def connect(self) -> None:
        if self.sock is not None:
            raise BenchError("benchmark expects one SOCKS connection")
        sock = socket.create_connection(("127.0.0.1", self.socks_port), timeout=10)
        sock.settimeout(300)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        sock.sendall(b"\x05\x01\x00")
        if recv_exact(sock, 2) != b"\x05\x00":
            sock.close()
            raise BenchError("Tor SOCKS listener did not accept no-auth SOCKS5")
        address = self.onion.encode("ascii")
        if len(address) > 255:
            sock.close()
            raise BenchError("onion hostname exceeds SOCKS5 domain-name limit")
        sock.sendall(b"\x05\x01\x00\x03" + bytes([len(address)]) + address + struct.pack("!H", 80))
        response = recv_exact(sock, 4)
        if response[0] != 5 or response[1] != 0:
            sock.close()
            raise BenchError(f"Tor SOCKS CONNECT failed with reply {response[1]}")
        atyp = response[3]
        if atyp == 1:
            recv_exact(sock, 4)
        elif atyp == 4:
            recv_exact(sock, 16)
        elif atyp == 3:
            name_length = recv_exact(sock, 1)[0]
            recv_exact(sock, name_length)
        else:
            sock.close()
            raise BenchError("Tor SOCKS CONNECT returned an unknown address type")
        recv_exact(sock, 2)
        self.sock = sock
        self.reader = SocketReader(sock)
        self.connection_count += 1

    def get(self, target: str) -> tuple[dict[str, Any], float]:
        if self.sock is None or self.reader is None:
            raise BenchError("Tor SOCKS connection has not been opened")
        started = time.perf_counter()
        request = (
            f"GET {target} HTTP/1.1\r\n"
            f"Host: {self.onion}\r\n"
            f"Authorization: Bearer {self.bearer_token}\r\n"
            "Accept: application/json\r\n"
            "Connection: keep-alive\r\n\r\n"
        ).encode("ascii")
        self.sock.sendall(request)
        status_line = self.reader.line().decode("ascii", "replace")
        parts = status_line.split()
        if len(parts) < 2 or not parts[1].isdigit():
            raise BenchError("Tor response had an invalid HTTP status line")
        status = int(parts[1])
        headers: dict[str, str] = {}
        while True:
            line = self.reader.line()
            if not line:
                break
            name, sep, value = line.partition(b":")
            if not sep:
                raise BenchError("Tor response had a malformed HTTP header")
            headers[name.decode("ascii", "replace").strip().lower()] = value.decode(
                "ascii", "replace"
            ).strip()
        if "content-length" not in headers:
            raise BenchError("Tor response omitted Content-Length")
        length = int(headers["content-length"])
        if length < 0 or length > 12_000_000:
            raise BenchError("Tor response body exceeded the 12 MB safety limit")
        body = self.reader.exact(length)
        elapsed_ms = (time.perf_counter() - started) * 1000
        return {
            "status": status,
            "content_type": headers.get("content-type", ""),
            "body": body,
            "connection": headers.get("connection", "").lower(),
        }, elapsed_ms

    def close(self) -> None:
        if self.sock is not None:
            try:
                self.sock.close()
            except OSError:
                pass
            self.sock = None
            self.reader = None


def verify_reply(route_id: str, target: str, reply: dict[str, Any], expected: dict[str, Any]) -> dict[str, Any]:
    body = reply["body"]
    digest = sha256(body)
    if reply["status"] != 200:
        raise BenchError(f"Tor request for {route_id} returned HTTP {reply['status']}")
    if reply["content_type"].split(";", 1)[0] != "application/json":
        raise BenchError(f"Tor response for {route_id} had an unexpected content type")
    if len(body) != expected["body_bytes"] or digest != expected["body_sha256"]:
        raise BenchError(f"Tor response for {route_id} differs from the verified local body")
    if reply["connection"] != "keep-alive":
        raise BenchError(f"Tor response for {route_id} did not preserve the HTTP connection")
    return {
        "id": route_id,
        "target": target,
        "status": reply["status"],
        "payload_bytes": len(body),
        "payload_sha256": digest,
        "matches_local_snapshot": True,
    }


def wait_for_control(port: int, cookie: Path, process: subprocess.Popen[bytes]) -> TorControl:
    return TorControl.connect(port, cookie, process)


def load_tor_version() -> str:
    completed = subprocess.run(["tor", "--version"], text=True, capture_output=True, check=True)
    return completed.stdout.splitlines()[0].strip()


def parse_catalog_targets(root_body: bytes) -> list[str]:
    try:
        root = json.loads(root_body)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise BenchError(f"catalog root was not valid JSON: {error}") from error
    entries = root.get("catalog") if isinstance(root, dict) else None
    if not isinstance(entries, list) or len(entries) != 5:
        raise BenchError("Reader catalog root did not contain the expected five page chunks")
    targets: list[str] = []
    for entry in entries:
        catalog_id = entry.get("id") if isinstance(entry, dict) else None
        if not isinstance(catalog_id, str) or not re.fullmatch(r"[0-9a-f]{32}", catalog_id):
            raise BenchError("Reader catalog root contained an invalid page ID")
        targets.append(f"/api/catalog/{catalog_id}.json")
    return targets


def sanitize_error(error: BaseException) -> str:
    value = str(error)
    value = re.sub(r"\b[a-z2-7]{56}\.onion\b", "[test onion]", value)
    value = re.sub(r"/tmp/tor-text-[^/\s]+", "[temporary directory]", value)
    value = re.sub(r"\b[0-9a-fA-F]{64}\b", "[identifier]", value)
    return value


def run(args: argparse.Namespace) -> dict[str, Any]:
    if shutil.which("tor") is None:
        raise BenchError("Tor is not installed")
    if args.warm_repeats < 5 or args.warm_repeats > 12:
        raise BenchError("warm repetitions must be between 5 and 12")
    if not 30 <= args.bootstrap_timeout <= 360:
        raise BenchError("bootstrap timeout must be between 30 and 360 seconds")
    if not 30 <= args.ready_timeout <= 240:
        raise BenchError("descriptor timeout must be between 30 and 240 seconds")
    if not SNAPSHOT.is_dir() or not (SNAPSHOT / "manifest.bin").is_file():
        raise BenchError(f"verified Reader API snapshot is not present: {SNAPSHOT}")
    manifest = SNAPSHOT / "manifest.bin"
    manifest_hash = sha256(manifest.read_bytes())
    golden_by_id, golden_hash, golden_doc = load_golden(GOLDEN)
    golden_rows = {route_id: golden_by_id[route_id] for route_id in set(WARM_IDS + [CATALOG_ROOT_ID, CATALOG_CHILD_ID])}

    initial_ids = list(dict.fromkeys([FIRST_ID, *WARM_IDS, CATALOG_ROOT_ID]))
    initial_targets = [golden_rows[route_id]["target"] for route_id in initial_ids]
    initial_bodies = extract_payloads(EXTRACTOR, SNAPSHOT, initial_targets)
    bodies_by_id = dict(zip(initial_ids, initial_bodies, strict=True))
    for route_id, target in zip(initial_ids, initial_targets, strict=True):
        check_golden_body(route_id, target, bodies_by_id[route_id], golden_rows[route_id])

    catalog_targets = parse_catalog_targets(bodies_by_id[CATALOG_ROOT_ID])
    if golden_rows[CATALOG_CHILD_ID]["target"] not in catalog_targets:
        raise BenchError("golden catalog page is not linked by the verified catalog root")
    catalog_bodies = extract_payloads(EXTRACTOR, SNAPSHOT, catalog_targets)
    catalog_page_data: list[dict[str, Any]] = []
    for target, body in zip(catalog_targets, catalog_bodies, strict=True):
        record = {
            "target": target,
            "payload_bytes": len(body),
            "payload_sha256": sha256(body),
            "matches_local_snapshot": True,
        }
        if target == golden_rows[CATALOG_CHILD_ID]["target"]:
            if len(body) != golden_rows[CATALOG_CHILD_ID]["body_bytes"] or record["payload_sha256"] != golden_rows[CATALOG_CHILD_ID]["body_sha256"]:
                raise BenchError("first catalog page does not match the golden response")
            record["matches_golden"] = True
        else:
            record["matches_golden"] = None
        catalog_page_data.append(record)

    payloads: dict[str, bytes] = {}
    route_records: dict[str, dict[str, Any]] = {}
    for route_id in WARM_IDS + [CATALOG_ROOT_ID]:
        row = golden_rows[route_id]
        payloads[row["target"]] = bodies_by_id[route_id]
        route_records[row["target"]] = row
    for page in catalog_page_data:
        target = page["target"]
        body = catalog_bodies[catalog_targets.index(target)]
        payloads[target] = body
        route_records[target] = {
            "body_bytes": len(body),
            "body_sha256": page["payload_sha256"],
        }
    catalog_body_budget = len(bodies_by_id[CATALOG_ROOT_ID]) + sum(
        len(body) for body in catalog_bodies
    )
    if catalog_body_budget > 4_100_000:
        raise BenchError("verified catalog exceeds the 4.1 MB one-pass transfer budget")
    warm_body_budget = sum(golden_rows[route_id]["body_bytes"] for route_id in WARM_IDS) * args.warm_repeats
    planned_body_budget = (
        golden_rows[FIRST_ID]["body_bytes"] + warm_body_budget + catalog_body_budget
    )
    if planned_body_budget > 5_000_000:
        raise BenchError("planned HTTP body transfer exceeds the 5 MB run budget")

    before_mem = read_meminfo()
    try:
        free_bytes_before = shutil.disk_usage("/tmp").free
    except OSError:
        free_bytes_before = None
    if free_bytes_before is not None and free_bytes_before < 256 * 1024 * 1024:
        raise BenchError("temporary filesystem has less than 256 MiB free")
    if before_mem.get("MemAvailable", 2**63) < 1024 * 1024:
        raise BenchError("host has less than 1 GiB of available memory")

    result: dict[str, Any] = {}
    processes: list[tuple[str, subprocess.Popen[bytes]]] = []
    tor_server: TorProcess | None = None
    tor_client: TorProcess | None = None
    controller: TorControl | None = None
    monitor: ResourceMonitor | None = None
    http_server: BodyServer | None = None
    http_thread: threading.Thread | None = None
    http_client: OnionHTTPClient | None = None

    with tempfile.TemporaryDirectory(prefix="tor-text-", dir="/tmp") as work_name:
        work = Path(work_name)
        os.chmod(work, 0o700)
        server_state = work / "service-state"
        client_state = work / "client-state"
        hidden_dir = server_state / "hidden-service"
        server_log = work / "service.log"
        client_log = work / "client.log"
        server_stderr = work / "service.stderr"
        client_stderr = work / "client.stderr"
        control_cookie = server_state / "control_auth_cookie"

        bearer_token = secrets.token_urlsafe(32)
        http_server = BodyServer(payloads, bearer_token)
        http_thread = threading.Thread(target=http_server.serve_forever, daemon=True, name="reader-test-http")
        http_thread.start()
        backend_port = int(http_server.server_address[1])
        control_port = choose_port()
        socks_port = choose_port()
        server_config = make_torrc(
            state_dir=server_state,
            log_path=server_log,
            control_port=control_port,
            control_cookie=control_cookie,
            hidden_service_dir=hidden_dir,
            backend_port=backend_port,
        )
        client_config = make_torrc(
            state_dir=client_state,
            log_path=client_log,
            socks_port=socks_port,
        )

        try:
            print("Starting temporary onion service and subscribing to descriptor events", flush=True)
            service_started = time.perf_counter()
            tor_server = TorProcess("service", server_config, server_log, server_stderr)
            processes.append(("tor_service", tor_server.process))
            controller = wait_for_control(control_port, control_cookie, tor_server.process)
            service_hostname_path = hidden_dir / "hostname"
            deadline = time.monotonic() + args.bootstrap_timeout
            print("Starting fresh Tor client", flush=True)
            client_started = time.perf_counter()
            tor_client = TorProcess("client", client_config, client_log, client_stderr)
            processes.append(("tor_client", tor_client.process))
            monitor = ResourceMonitor(processes)
            monitor.start()

            service_bootstrap_ms = tor_server.wait_bootstrap(args.bootstrap_timeout)
            print(f"Temporary onion service bootstrapped in {service_bootstrap_ms / 1000:.1f}s", flush=True)
            uploads = controller.wait_for_upload(args.ready_timeout, tor_server.process)
            service_ready_ms = (time.perf_counter() - service_started) * 1000
            if not service_hostname_path.is_file():
                raise BenchError("Tor did not create the temporary onion hostname")
            onion = service_hostname_path.read_text(encoding="ascii").strip()
            if not ONION_RE.fullmatch(onion):
                raise BenchError("Tor created an invalid v3 onion hostname")
            client_bootstrap_ms = tor_client.wait_bootstrap(args.bootstrap_timeout)
            if time.monotonic() > deadline + args.ready_timeout:
                raise BenchError("Tor bootstrap and descriptor setup exceeded the safety deadline")
            print(f"Fresh Tor client bootstrapped in {client_bootstrap_ms / 1000:.1f}s", flush=True)
            print("Measuring first passage access over Tor", flush=True)
            http_client = OnionHTTPClient(socks_port, onion, bearer_token)
            first_route = golden_rows[FIRST_ID]
            first_start = time.perf_counter()
            http_client.connect()
            first_reply, first_http_ms = http_client.get(first_route["target"])
            first_access_ms = (time.perf_counter() - first_start) * 1000
            first_record = verify_reply(FIRST_ID, first_route["target"], first_reply, first_route)
            first_record["elapsed_ms_including_socks_and_onion_setup"] = round(first_access_ms, 2)
            first_record["http_request_ms_on_established_stream"] = round(first_http_ms, 2)
            print(f"First passage access completed in {first_access_ms / 1000:.1f}s ({first_record['payload_bytes']} body bytes)", flush=True)

            warm_samples: dict[str, list[float]] = {route_id: [] for route_id in WARM_IDS}
            warm_successes: dict[str, int] = {route_id: 0 for route_id in WARM_IDS}
            total_warm = len(WARM_IDS) * args.warm_repeats
            ordinal = 0
            for repeat in range(args.warm_repeats):
                for route_id in WARM_IDS:
                    ordinal += 1
                    row = golden_rows[route_id]
                    reply, elapsed = http_client.get(row["target"])
                    verify_reply(route_id, row["target"], reply, row)
                    warm_samples[route_id].append(elapsed)
                    warm_successes[route_id] += 1
                    if ordinal % 12 == 0 or ordinal == total_warm:
                        print(f"Warm text requests {ordinal}/{total_warm}", flush=True)

            print("Fetching the Reader catalog root and five linked pages once", flush=True)
            catalog_started = time.perf_counter()
            root_row = golden_rows[CATALOG_ROOT_ID]
            catalog_root_reply, catalog_root_ms = http_client.get(root_row["target"])
            root_record = verify_reply(CATALOG_ROOT_ID, root_row["target"], catalog_root_reply, root_row)
            network_page_targets = parse_catalog_targets(catalog_root_reply["body"])
            if network_page_targets != catalog_targets:
                raise BenchError("network catalog links differ from the locally verified catalog")
            page_records: list[dict[str, Any]] = []
            total_catalog_payload = root_record["payload_bytes"]
            for index, (target, expected) in enumerate(zip(catalog_targets, catalog_page_data, strict=True), start=1):
                reply, elapsed = http_client.get(target)
                metadata = {
                    "body_bytes": expected["payload_bytes"],
                    "body_sha256": expected["payload_sha256"],
                }
                record = verify_reply(f"catalog-page-{index}", target, reply, metadata)
                record["elapsed_ms"] = round(elapsed, 2)
                record["matches_golden"] = expected["matches_golden"]
                page_records.append(record)
                total_catalog_payload += record["payload_bytes"]
                print(f"Catalog page {index}/5 transferred ({record['payload_bytes']} body bytes)", flush=True)
            catalog_elapsed_ms = (time.perf_counter() - catalog_started) * 1000
            root_record["elapsed_ms"] = round(catalog_root_ms, 2)

            pooled_warm = [sample for route_samples in warm_samples.values() for sample in route_samples]
            per_route: dict[str, Any] = {}
            for route_id in WARM_IDS:
                row = golden_rows[route_id]
                per_route[route_id] = {
                    "target": row["target"],
                    "payload_bytes": row["body_bytes"],
                    "payload_sha256": row["body_sha256"],
                    **timing_summary(warm_samples[route_id]),
                }
            with http_server.count_lock:
                served_counts = dict(http_server.request_counts)
                not_found = http_server.not_found_count
            if not_found != 0:
                raise BenchError("temporary HTTP endpoint received an unknown route")
            expected_counts: dict[str, int] = {target: 0 for target in payloads}
            expected_counts[first_route["target"]] += 1
            for route_id in WARM_IDS:
                expected_counts[golden_rows[route_id]["target"]] += args.warm_repeats
            expected_counts[root_row["target"]] += 1
            for target in catalog_targets:
                expected_counts[target] += 1
            if served_counts != expected_counts:
                raise BenchError("temporary HTTP endpoint request counts did not match the plan")
            if http_client.connection_count != 1:
                raise BenchError("benchmark did not use exactly one Tor SOCKS connection")

            try:
                tor_version = load_tor_version()
            except (OSError, subprocess.CalledProcessError):
                tor_version = "unknown"
            result = {
                "schema": 1,
                "created_at_utc": datetime.now(timezone.utc).isoformat(),
                "tor_version": tor_version,
                "method": {
                    "service": "fresh temporary v3 onion service",
                    "client": "fresh independent Tor SOCKS client",
                    "bearer_token_required": True,
                    "bearer_token_entropy_bits": 256,
                    "onion_address_retained": False,
                    "service_descriptor_upload_events": uploads,
                    "backend_bind": "127.0.0.1",
                    "http_connection_reused": True,
                    "socks_connections": http_client.connection_count,
                    "exit_nodes_used": False,
                    "tor_payload_metrics": "HTTP response bodies; excludes Tor cell and link overhead",
                },
                "source": {
                    "snapshot": "reader-hermit-pilot/target/hermit-reader-integration/reader-api-snapshot-v2",
                    "snapshot_manifest_sha256": manifest_hash,
                    "golden_reference": "reader-hermit-pilot/target/hermit-reader-integration/released-api-parity/linux-golden-v2.json",
                    "golden_reference_sha256": golden_hash,
                    "source_database_bytes": golden_doc.get("database", {}).get("bytes"),
                    "source_database_sha256": golden_doc.get("database", {}).get("sha256"),
                    "selected_golden_bodies_verified_before_network": len(WARM_IDS) + 2,
                    "all_network_body_hashes_verified": True,
                },
                "bootstrap": {
                    "service_cold_bootstrap_ms": round(service_bootstrap_ms, 2),
                    "service_ready_after_descriptor_upload_ms": round(service_ready_ms, 2),
                    "client_cold_bootstrap_ms": round(client_bootstrap_ms, 2),
                },
                "first_access": first_record,
                "warm_text": {
                    "repetitions_per_route": args.warm_repeats,
                    "small_text_and_link_request_count": len(WARM_IDS) * args.warm_repeats,
                    "per_route": per_route,
                    "pooled": timing_summary(pooled_warm),
                },
                "catalog_once_after_warm_text": {
                    "request_count": 6,
                    "root": root_record,
                    "pages": page_records,
                    "page_payload_bytes": sum(page["payload_bytes"] for page in page_records),
                    "total_payload_bytes_including_root": total_catalog_payload,
                    "sequential_elapsed_ms": round(catalog_elapsed_ms, 2),
                    "repetitions": 1,
                },
                "transfer_totals": {
                    "http_requests": 1 + len(WARM_IDS) * args.warm_repeats + 6,
                    "body_payload_bytes": sum(
                        route_records[target]["body_bytes"] * count
                        for target, count in expected_counts.items()
                    ),
                    "distinct_routes": len(payloads),
                    "unknown_routes": not_found,
                    "server_counts_match_plan": True,
                },
                "resources": {
                    "host_memavailable_kib_before": before_mem.get("MemAvailable"),
                    "host_swapfree_kib_before": before_mem.get("SwapFree"),
                    "host_memavailable_kib_after": read_meminfo().get("MemAvailable"),
                    "host_swapfree_kib_after": read_meminfo().get("SwapFree"),
                    "tmp_free_bytes_before": free_bytes_before,
                    "tor_process_peak_rss_kib": monitor.finish() if monitor is not None else {},
                },
            }
        finally:
            if http_client is not None:
                http_client.close()
            if controller is not None:
                controller.close()
            if tor_client is not None:
                tor_client.stop()
            if tor_server is not None:
                tor_server.stop()
            if http_server is not None:
                http_server.shutdown()
                http_server.server_close()
            if http_thread is not None:
                http_thread.join(timeout=3)
            if monitor is not None and monitor.thread.is_alive():
                monitor.finish()
    if result:
        result["resources"]["tmp_free_bytes_after_cleanup"] = shutil.disk_usage("/tmp").free
        result["resources"]["temporary_tor_processes_stopped"] = all(
            process is None or process.process.poll() is not None
            for process in (tor_server, tor_client)
        )
        result["resources"]["temporary_state_and_keys_removed_at_exit"] = not work.exists()
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--warm-repeats", type=int, default=12)
    parser.add_argument("--bootstrap-timeout", type=float, default=360.0)
    parser.add_argument("--ready-timeout", type=float, default=240.0)
    parser.add_argument("--output", type=Path, default=HERE / "results.json")
    args = parser.parse_args()
    output = args.output.resolve()
    if output.exists():
        raise BenchError(f"refusing to overwrite benchmark result: {output}")
    try:
        result = run(args)
        output.parent.mkdir(mode=0o755, parents=True, exist_ok=True)
        temp_path = output.with_suffix(output.suffix + ".tmp")
        if temp_path.exists():
            raise BenchError(f"temporary result file already exists: {temp_path}")
        temp_path.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        os.chmod(temp_path, 0o644)
        temp_path.replace(output)
        print(f"Benchmark results saved to {output}", flush=True)
        print(
            "Summary: cold client bootstrap {:.1f}s, first access {:.1f}s, warm text p50/p95 {:.0f}/{:.0f} ms, catalog {} bytes in {:.1f}s".format(
                result["bootstrap"]["client_cold_bootstrap_ms"] / 1000,
                result["first_access"]["elapsed_ms_including_socks_and_onion_setup"] / 1000,
                result["warm_text"]["pooled"]["p50_ms"],
                result["warm_text"]["pooled"]["p95_ms"],
                result["catalog_once_after_warm_text"]["total_payload_bytes_including_root"],
                result["catalog_once_after_warm_text"]["sequential_elapsed_ms"] / 1000,
            ),
            flush=True,
        )
        return 0
    except (BenchError, OSError, subprocess.SubprocessError, json.JSONDecodeError) as error:
        print(f"Tor text benchmark failed: {sanitize_error(error)}", file=os.sys.stderr, flush=True)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
