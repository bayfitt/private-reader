#!/usr/bin/env python3
"""Boot the one-image Hermit backend with fresh, disposable lab identities.

The smoke runs in a new network namespace with one private TAP and no default
route, so Asterinas, host PDF workers, and public services cannot be reached.
The default mode checks an invitation-backed browser session across restart;
``--public-reader`` checks anonymous allowlisted reads and same-origin print
provenance across restart. ``--android-public-http-probe --public-reader``
holds a guest behind a loopback-only HTTP bridge. ``--android-public-https-probe
--public-reader`` instead binds a Tailscale-address HTTPS bridge filtered to
one explicitly named Android peer. No mode claims PWA print-preview parity.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from html.parser import HTMLParser
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import pwd
import re
import secrets
import shutil
import signal
import http.client
import socket
import ssl
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
from typing import Iterable
from urllib.parse import quote, urlencode


ACK = "I_CONFIRM_DISPOSABLE_ISOLATED_LAB"
GUEST_IP = "10.254.253.2"
GATEWAY_IP = "10.254.253.1"
TAILSCALE_IPV4_RANGE = ipaddress.ip_network("100.64.0.0/10")
ANDROID_PROBE_UDS_ENV = "READER_HERMIT_E2E_ANDROID_UDS"
ANDROID_PROBE_INVITE_ENV = "READER_HERMIT_E2E_ANDROID_INVITE"
ANDROID_PROBE_READY_ENV = "READER_HERMIT_E2E_ANDROID_READY"
ANDROID_PUBLIC_HTTP_UDS_ENV = "READER_HERMIT_E2E_ANDROID_PUBLIC_HTTP_UDS"
ANDROID_PUBLIC_HTTP_READY_ENV = "READER_HERMIT_E2E_ANDROID_PUBLIC_HTTP_READY"
ANDROID_PUBLIC_HTTPS_UDS_ENV = "READER_HERMIT_E2E_ANDROID_PUBLIC_HTTPS_UDS"
ANDROID_PUBLIC_HTTPS_READY_ENV = "READER_HERMIT_E2E_ANDROID_PUBLIC_HTTPS_READY"
ANDROID_PROBE_MIN_SECONDS = 30
ANDROID_PROBE_MAX_SECONDS = 600
ANDROID_PROBE_CHILD_GRACE_SECONDS = 30
ANDROID_PUBLIC_HTTP_BIND_HOST = "127.0.0.1"
BROWSER_PROVENANCE_HEADERS = {
    "Origin": "https://reader.test",
    "X-Private-Reader-Request": "same-origin",
    "Sec-Fetch-Site": "same-origin",
}
PUBLIC_LOOPBACK_PROVENANCE_HEADERS = {
    "Host": "127.0.0.1",
    "Origin": "http://127.0.0.1",
    "X-Private-Reader-Request": "same-origin",
    "Sec-Fetch-Site": "same-origin",
}
READY_MARKERS = (
    b"reader-hermit: browser HTTP ready at ",
)
PWA_SHELL_PATHS = (
    "/reader/index.html",
    "/reader/styles.css",
    "/reader/app.js",
    "/reader/sw.js",
    "/reader/manifest.webmanifest",
    "/reader/transliteration.wasm",
    "/reader/layout-wasm/reader_layout_wasm.wasm",
    "/reader/icons/reader-native.png",
    "/reader/icons/reader-native-512.png",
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
    ("public-reader-session-without-cookie", "No public-mode session status was checked without a browser cookie."),
    ("public-reader-allowlisted-reads", "No anonymous PWA bootstrap, pinned metadata, catalog, and passage reads were checked in public mode."),
    ("public-reader-print-provenance", "No anonymous same-origin print request and missing-provenance rejection were checked."),
    ("public-reader-rate-limit", "No anonymous client was driven past its request bucket and checked for HTTP 429 with Retry-After."),
    ("browser-secure-cookie", "No HTTPS browser has exercised the Secure cookie."),
    ("guest-seccomp", "Hermit is a unikernel; guest Linux seccomp is not applicable."),
    ("uhyve-host-syscall-filter", "The root-running Uhyve host process has no verified syscall filter in this test tier."),
    ("android-enrollment", "The HTTP smoke does not run an Android Reader client."),
    ("android-invite-replay", "The HTTP smoke does not submit a WireGuard enrollment invite."),
    ("revocation", "No enrolled test device is available in this tier."),
    ("restart-recovery", "The guest has not been restarted with its redeemed browser session verified."),
    ("direct-wireguard-ipv4", "No encrypted Reader session is established."),
    ("direct-wireguard-ipv6", "The private boot network is IPv4-only."),
    ("nostr-endpoint-recovery", "No external test relay is reachable in this isolated namespace."),
    ("derp-fallback", "No external test relay is reachable in this isolated namespace."),
    ("tor-onion-reachability", "The isolated namespace has no egress route or Tor client."),
    ("uncached-passage-parity", "The smoke checks one authenticated HTTP passage, not PWA rendering or multi-section parity."),
    ("pdf-rendering-parity", "No PDF request is sent: the PWA print action uses window.print()."),
    ("fault-injection", "Storage, relay, and render failure injection is not part of boot smoke."),
    ("android-emulator", "Android emulator UI and print preview are not automatically verified by this probe."),
    ("android-print-probe-listener", "No tailnet-only HTTPS Android probe listener was started."),
    ("android-public-http-probe-listener", "No loopback-only public Reader HTTP listener was held for Android."),
    ("android-public-https-probe-listener", "No exact-peer-filtered tailnet HTTPS public Reader listener was held for Android."),
    ("physical-arm64", "No physical device is attached to this isolated guest."),
    ("performance-benchmarks", "Boot-only evidence is not a benchmark."),
)
VERIFIED_HTTP_GATES = frozenset({
    "browser-session-http-contract",
    "browser-invite-replay",
    "authenticated-pinned-library-read",
})
VERIFIED_PUBLIC_HTTP_GATES = frozenset({
    "public-reader-session-without-cookie",
    "public-reader-allowlisted-reads",
    "public-reader-print-provenance",
})
VERIFIED_PUBLIC_RATE_LIMIT_GATES = frozenset({"public-reader-rate-limit"})
VERIFIED_BROWSER_GATES = frozenset({"browser-secure-cookie"})
VERIFIED_RESTART_GATES = frozenset({"restart-recovery"})
NOT_APPLICABLE_GATES = frozenset({"guest-seccomp"})
VERIFIED_ANDROID_PROBE_GATES = frozenset({"android-print-probe-listener"})
VERIFIED_ANDROID_PUBLIC_HTTP_PROBE_GATES = frozenset({"android-public-http-probe-listener"})
VERIFIED_ANDROID_PUBLIC_HTTPS_PROBE_GATES = frozenset({"android-public-https-probe-listener"})
SECURE_COOKIE_PROBE_PATH = "/__reader_e2e__/secure-cookie.html"
DEFAULT_SESSION_COOKIE_NAME = "private_reader_session"
# The guest allows 90 requests immediately and then refills at 1.5 per second.
# A bounded parallel burst leaves margin for that refill while staying below
# the guest's 32-connection limit.
PUBLIC_RATE_LIMIT_TEST_REQUESTS = 200
PUBLIC_RATE_LIMIT_TEST_WORKERS = 16
PUBLIC_RATE_LIMIT_TEST_CLIENT = "198.51.100.17"
PUBLIC_RATE_LIMIT_TEST_OTHER_CLIENT = "198.51.100.18"


def valid_session_cookie_name(value: str) -> bool:
    allowed = "!#$%&'*+-.^_`|~"
    return (
        bool(value)
        and len(value) <= 128
        and value.isascii()
        and all(character.isalnum() or character in allowed for character in value)
    )


def guest_cookie_arguments(cookie_name: str, *, public_reader: bool = False) -> list[str]:
    guest_args: list[str] = []
    if public_reader:
        guest_args.append("--public-reader")
    if cookie_name != DEFAULT_SESSION_COOKIE_NAME:
        guest_args.extend(("--session-cookie-name", cookie_name))
    return ["--", *guest_args] if guest_args else []


class HarnessError(RuntimeError):
    pass


class GracefulProbeShutdown(BaseException):
    """Internal signal used to unwind a disposable probe child through cleanup."""


@dataclass(frozen=True, repr=False)
class BrowserSessionMaterial:
    invitation: str
    session_id: str
    session_secret: str
    cookie: str


def require(condition: bool, message: str) -> None:
    if not condition:
        raise HarnessError(message)


def validate_browser_identity(uid: int, gid: int) -> tuple[int, int]:
    require(uid > 0 and gid >= 0, "Chrome must run as an unprivileged user")
    return uid, gid


def browser_process_options(uid: int, gid: int) -> dict[str, object]:
    validate_browser_identity(uid, gid)
    return {"user": uid, "group": gid, "extra_groups": ()}


def resolve_browser_identity(chrome: Path) -> tuple[int, int]:
    """Choose a low-privilege account that can execute the installed Chrome."""
    requested_uid = os.environ.get("READER_HERMIT_BROWSER_UID")
    requested_gid = os.environ.get("READER_HERMIT_BROWSER_GID")
    try:
        if requested_uid is not None and requested_gid is not None:
            uid, gid = int(requested_uid), int(requested_gid)
        elif os.geteuid() != 0:
            uid, gid = os.geteuid(), os.getegid()
        elif os.environ.get("SUDO_UID") is not None:
            uid = int(os.environ["SUDO_UID"])
            gid = int(os.environ.get("SUDO_GID", pwd.getpwuid(uid).pw_gid))
        else:
            account = pwd.getpwnam("nobody")
            uid, gid = account.pw_uid, account.pw_gid
    except (KeyError, ValueError, OSError) as error:
        raise HarnessError("no unprivileged account is available for the Chrome probe") from error
    uid, gid = validate_browser_identity(uid, gid)
    try:
        executable = os.access(chrome, os.X_OK, effective_ids=(uid, gid))
    except (NotImplementedError, OSError) as error:
        raise HarnessError("cannot verify unprivileged access to the Chrome executable") from error
    require(executable, "the selected unprivileged account cannot execute the installed Chrome binary")
    return uid, gid


def prepare_browser_directories(root: Path, uid: int, gid: int) -> tuple[Path, Path, Path]:
    """Create a private disposable profile, home, and temp directory for Chrome."""
    validate_browser_identity(uid, gid)
    require(root.is_dir() and not root.is_symlink(), "Chrome temporary root must be a real directory")
    try:
        if os.geteuid() == 0:
            os.chown(root, uid, gid)
        else:
            require((os.geteuid(), os.getegid()) == (uid, gid),
                    "cannot prepare a Chrome profile for a different unprivileged account")
        os.chmod(root, 0o700)
        profile = root / "profile"
        home = root / "home"
        tmp = root / "tmp"
        for path in (profile, home, tmp):
            path.mkdir(mode=0o700)
            if os.geteuid() == 0:
                os.chown(path, uid, gid)
            os.chmod(path, 0o700)
            metadata = path.stat()
            require(metadata.st_uid == uid and metadata.st_gid == gid
                    and stat.S_IMODE(metadata.st_mode) == 0o700,
                    "Chrome profile directories must be private and owned by the browser user")
    except OSError as error:
        raise HarnessError("could not prepare the private unprivileged Chrome profile") from error
    return profile, home, tmp


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def runner_provenance(args: argparse.Namespace) -> dict[str, object]:
    """Return only a source digest and explicitly named non-sensitive modes."""
    return {
        "source_sha256": sha256(Path(__file__).resolve()),
        "mode_flags": {
            "browser_secure_cookie": bool(args.browser_secure_cookie),
            "android_print_probe": bool(args.android_print_probe),
            "android_public_http_probe": bool(args.android_public_http_probe),
            "android_public_https_probe": bool(args.android_public_https_probe),
            "public_reader": bool(args.public_reader),
        },
    }


def validate_android_probe_duration(seconds: int) -> None:
    require(ANDROID_PROBE_MIN_SECONDS <= seconds <= ANDROID_PROBE_MAX_SECONDS,
            "Android probe duration must be between 30 and 600 seconds")


def tailnet_probe_identity(status_json: str, expected_peer_ip: str) -> tuple[str, str]:
    """Return the local IPv4 and DNS name only for an online exact tailnet peer."""
    try:
        expected = ipaddress.ip_address(expected_peer_ip)
        status = json.loads(status_json)
    except (ValueError, TypeError, json.JSONDecodeError) as error:
        raise HarnessError("invalid Tailscale status or Android peer IP") from error
    require(isinstance(expected, ipaddress.IPv4Address),
            "Android peer must be an explicit Tailscale IPv4 address")
    require(expected in TAILSCALE_IPV4_RANGE,
            "Android peer address is outside the Tailscale IPv4 range")
    require(isinstance(status, dict), "Tailscale status is not an object")
    local = status.get("Self")
    peers = status.get("Peer")
    require(isinstance(local, dict) and isinstance(peers, dict),
            "Tailscale status is missing self or peer records")
    local_ips = local.get("TailscaleIPs")
    dns_name = local.get("DNSName")
    require(isinstance(local_ips, list) and isinstance(dns_name, str),
            "Tailscale status is missing the local tailnet address or DNS name")
    local_v4 = [str(ip) for ip in local_ips
                if isinstance(ip, str) and _is_ipv4(ip)]
    require(len(local_v4) == 1, "Tailscale self must have exactly one IPv4 address")
    require(ipaddress.ip_address(local_v4[0]) in TAILSCALE_IPV4_RANGE,
            "local bind address is outside the Tailscale IPv4 range")
    host_name = dns_name.rstrip(".")
    require(host_name.endswith(".ts.net") and len(host_name) <= 253,
            "Tailscale self DNS name is not a MagicDNS hostname")
    matches = []
    for peer in peers.values():
        if not isinstance(peer, dict):
            continue
        addresses = peer.get("TailscaleIPs")
        if isinstance(addresses, list) and expected_peer_ip in addresses:
            matches.append(peer)
    require(len(matches) == 1 and matches[0].get("Online") is True,
            "the exact Android Tailscale peer is missing or offline")
    require(expected_peer_ip not in local_v4,
            "Android peer address must not be the local Tailscale address")
    return local_v4[0], host_name


def _is_ipv4(value: str) -> bool:
    try:
        return isinstance(ipaddress.ip_address(value), ipaddress.IPv4Address)
    except ValueError:
        return False


def require_tailscale_interface_address(bind_ip: str, ip_output: str) -> None:
    addresses = re.findall(r"\binet\s+([0-9.]+)/[0-9]+\b", ip_output)
    require(bind_ip in addresses,
            "Tailscale bind address is not assigned to tailscale0")


def validate_tailnet_tls_pair(certificate: Path, private_key: Path, host_name: str) -> tuple[Path, Path]:
    cert = regular_file(certificate, "Tailscale TLS certificate")
    key = regular_file(private_key, "Tailscale TLS private key")
    require(stat.S_IMODE(key.stat().st_mode) == 0o600,
            "Tailscale TLS private key must have mode 0600")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    try:
        context.load_cert_chain(str(cert), str(key))
        certificate_info = ssl._ssl._test_decode_cert(str(cert))
        dns_names = [value for kind, value in certificate_info.get("subjectAltName", ())
                     if kind == "DNS"]
        require(host_name in dns_names,
                "Tailscale TLS certificate does not contain the local MagicDNS name")
        valid_from = ssl.cert_time_to_seconds(certificate_info["notBefore"])
        valid_until = ssl.cert_time_to_seconds(certificate_info["notAfter"])
        require(valid_from <= time.time() <= valid_until,
                "Tailscale TLS certificate is not currently valid")
    except (KeyError, OSError, ssl.SSLError, ValueError) as error:
        raise HarnessError("Tailscale TLS certificate/key does not match the local MagicDNS name") from error
    return cert, key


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


def private_temp_root(path: Path) -> Path:
    """Resolve an existing scratch parent without accepting a symlink root."""
    require(path.is_dir() and not path.is_symlink(),
            "E2E temporary root must be an existing real directory")
    require(os.access(path, os.W_OK | os.X_OK),
            "E2E temporary root must be writable and searchable")
    return path.resolve(strict=True)


def clean_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "LC_ALL": "C"}
    if extra:
        env.update(extra)
    return env


def e2e_support_environment(work: Path) -> dict[str, str]:
    """Keep the helper's strict temp-root check aligned with the private workspace."""
    return {
        "READER_HERMIT_E2E_NETNS": "1",
        "TMPDIR": str(work.parent),
    }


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


def create_fresh_state(
    work: Path,
    admin: Path,
    mint: Path,
    *,
    create_browser_invite: bool = True,
) -> tuple[Path, Path | None]:
    """Create new role keys and optionally a browser invite; never imports user state."""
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
    browser_invite: Path | None = None
    if create_browser_invite:
        browser_invite = work / "browser-invite.code"
        run_private(
            [admin, "e2e-support", "issue-browser", broker, browser_invite,
             "--ack-lab", ACK],
            "issue one disposable browser invitation",
            extra_env=e2e_support_environment(work),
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


def browser_probe_html(
    invitation: str,
    session_id: str,
    session_secret: str,
    cookie_name: str = DEFAULT_SESSION_COOKIE_NAME,
) -> bytes:
    """Build a one-shot page whose rendered result contains no secret material."""
    body = json.dumps({
        "invitation": invitation,
        "session_id": session_id,
        "session_secret": session_secret,
    }, separators=(",", ":"))
    body_literal = json.dumps(body)
    cookie_name_literal = json.dumps(cookie_name)
    document = f"""<!doctype html>
<meta charset="utf-8">
<title>Reader secure-cookie probe</title>
<link rel="icon" href="data:,">
<pre id="reader-e2e-result">pending</pre>
<script>
(async () => {{
  const result = {{
    secure_context: window.isSecureContext === true,
    exchange_status: null,
    authenticated_status: null,
    cookie_visible_to_document: false,
    complete: false
  }};
  try {{
    if (result.secure_context) {{
      const exchange = await fetch("/api/private-reader/web/session", {{
        method: "POST",
        credentials: "same-origin",
        headers: {{
          "Content-Type": "application/json",
          "Accept": "application/json",
          "X-Private-Reader-Request": "same-origin"
        }},
        body: {body_literal}
      }});
      result.exchange_status = exchange.status;
      const cookieName = {cookie_name_literal};
      result.cookie_visible_to_document = document.cookie.split(";").some(
        value => value.trim().startsWith(cookieName + "=")
      );
      const status = await fetch("/api/private-reader/web/session", {{
        method: "GET",
        credentials: "same-origin",
        headers: {{"Accept": "application/json"}}
      }});
      result.authenticated_status = status.status;
    }}
  }} catch (_) {{
    result.fetch_failed = true;
  }}
  result.complete = true;
  document.getElementById("reader-e2e-result").textContent = JSON.stringify(result);
}})();
</script>
"""
    return document.encode("utf-8")


def normalize_guest_host_header(headers: bytes, *, host_header: bytes = b"reader.test") -> bytes:
    lines = headers.split(b"\r\n")
    require(len(lines) >= 3 and lines[-2:] == [b"", b""],
            "browser probe received malformed HTTP headers")
    require(b"\r" not in host_header and b"\n" not in host_header,
            "browser probe received an invalid Host value")
    host_count = 0
    normalized = [lines[0]]
    for line in lines[1:-2]:
        name, separator, _value = line.partition(b":")
        if separator and name.strip().lower() == b"host":
            host_count += 1
        elif separator and name.strip().lower() == b"connection":
            continue
        else:
            normalized.append(line)
    require(host_count == 1, "browser probe requires exactly one Host header")
    normalized.extend((b"Host: " + host_header, b"Connection: close", b"", b""))
    return b"\r\n".join(normalized)


def has_http_header(headers: bytes, expected_name: bytes) -> bool:
    lines = headers.split(b"\r\n")
    return any(
        separator and name.strip().lower() == expected_name.lower()
        for line in lines[1:-2]
        for name, separator, _value in [line.partition(b":")]
    )


def without_http_header(headers: bytes, removed_name: bytes) -> bytes:
    """Remove a request header without forwarding browser cookie state."""
    lines = headers.split(b"\r\n")
    require(len(lines) >= 3 and lines[-2:] == [b"", b""],
            "public HTTPS probe received malformed HTTP headers")
    kept = [lines[0]]
    for line in lines[1:-2]:
        require(not line.startswith((b" ", b"\t")),
                "public HTTPS probe rejects folded headers")
        name, separator, _value = line.partition(b":")
        require(separator and name.strip(),
                "public HTTPS probe received a malformed header")
        if name.strip().lower() != removed_name.lower():
            kept.append(line)
    kept.extend((b"", b""))
    return b"\r\n".join(kept)


def is_loopback_http_authority(authority: bytes) -> bool:
    """Accept only a loopback Host authority, optionally with a valid port."""
    try:
        value = authority.decode("ascii")
    except UnicodeDecodeError:
        return False
    if not value or any(ord(char) <= 32 or ord(char) >= 127 for char in value):
        return False
    if any(char in value for char in "/\\?#@"):
        return False

    port: str | None = None
    if value.startswith("["):
        closing = value.find("]")
        if closing < 0:
            return False
        host = value[1:closing]
        suffix = value[closing + 1:]
        if suffix:
            if not suffix.startswith(":"):
                return False
            port = suffix[1:]
        try:
            address = ipaddress.ip_address(host)
        except ValueError:
            return False
        if not isinstance(address, ipaddress.IPv6Address) or not address.is_loopback:
            return False
    else:
        if value.count(":") > 1:
            return False
        host, separator, raw_port = value.partition(":")
        if separator:
            port = raw_port
        if host.lower() == "localhost":
            pass
        else:
            try:
                address = ipaddress.ip_address(host)
            except ValueError:
                return False
            if not isinstance(address, ipaddress.IPv4Address) or not address.is_loopback:
                return False

    return port is None or (port.isdecimal() and 1 <= int(port) <= 65535)


def normalize_loopback_guest_host_header(headers: bytes) -> bytes:
    """Keep Android's localhost authority so public print provenance can match."""
    lines = headers.split(b"\r\n")
    require(len(lines) >= 3 and lines[-2:] == [b"", b""],
            "loopback HTTP probe received malformed headers")
    request_line = lines[0].split(b" ")
    require(len(request_line) == 3 and request_line[0] in (b"GET", b"HEAD")
            and request_line[1].startswith(b"/")
            and request_line[2] in (b"HTTP/1.0", b"HTTP/1.1"),
            "loopback HTTP probe requires an origin-form read request")
    host_values: list[bytes] = []
    for line in lines[1:-2]:
        require(not line.startswith((b" ", b"\t")),
                "loopback HTTP probe rejects folded headers")
        name, separator, value = line.partition(b":")
        require(separator and name.strip(),
                "loopback HTTP probe received a malformed header")
        if name.strip().lower() == b"host":
            host_values.append(value.strip())
    require(len(host_values) == 1,
            "loopback HTTP probe requires exactly one Host header")
    require(is_loopback_http_authority(host_values[0]),
            "loopback HTTP probe requires a localhost Host authority")
    return normalize_guest_host_header(headers, host_header=host_values[0])


class LoopbackTlsProbeProxy:
    """Temporary HTTPS terminator that forwards only to the isolated guest."""

    def __init__(self, certificate: Path, private_key: Path, probe_html: bytes | None,
                 *, bind_host: str = "127.0.0.1", expected_peer_ip: str | None = None,
                 upstream_unix_path: Path | None = None, anonymous_public_reader: bool = False,
                 external_host_name: str | None = None) -> None:
        self._probe_html = probe_html
        self._expected_peer_ip = expected_peer_ip
        self._upstream_unix_path = upstream_unix_path
        self._anonymous_public_reader = anonymous_public_reader
        self._external_host_name = external_host_name
        if external_host_name is not None:
            require(re.fullmatch(r"[A-Za-z0-9.-]+", external_host_name) is not None,
                    "Android public HTTPS host must be a DNS name")
        self._context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self._context.load_cert_chain(str(certificate), str(private_key))
        self._listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._listener.bind((bind_host, 0))
        self._listener.listen(8)
        self._listener.settimeout(0.2)
        address = self._listener.getsockname()
        require(address[0] == bind_host,
                "HTTPS probe listener did not bind the requested interface address")
        self.port = int(address[1])
        self.bind_host = str(address[0])
        self._expected_host_header = (
            f"{external_host_name}:{self.port}".encode("ascii")
            if external_host_name is not None else None
        )
        self._stopping = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self) -> "LoopbackTlsProbeProxy":
        self._thread.start()
        return self

    def __exit__(self, _kind: object, _value: object, _traceback: object) -> None:
        self._stopping.set()
        try:
            self._listener.close()
        except OSError:
            pass
        self._thread.join(timeout=2)

    @staticmethod
    def _read_headers(stream: ssl.SSLSocket) -> tuple[bytes, bytes]:
        data = bytearray()
        while b"\r\n\r\n" not in data:
            chunk = stream.recv(min(4096, 65536 - len(data)))
            if not chunk:
                return b"", b""
            data.extend(chunk)
            if len(data) >= 65536 and b"\r\n\r\n" not in data:
                raise OSError("request headers exceeded the probe limit")
        end = data.index(b"\r\n\r\n") + 4
        return bytes(data[:end]), bytes(data[end:])

    def _serve(self) -> None:
        while not self._stopping.is_set():
            try:
                client, _address = self._listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            if self._expected_peer_ip is not None and _normalized_ip(_address[0]) != self._expected_peer_ip:
                try:
                    client.close()
                except OSError:
                    pass
                continue
            threading.Thread(target=self._handle, args=(client,), daemon=True).start()

    def _handle(self, client: socket.socket) -> None:
        upstream: socket.socket | None = None
        try:
            client.settimeout(10)
            with self._context.wrap_socket(client, server_side=True) as tls_client:
                tls_client.settimeout(10)
                headers, remainder = self._read_headers(tls_client)
                if not headers:
                    return
                if self._anonymous_public_reader:
                    headers = without_http_header(headers, b"cookie")
                request_line = headers.split(b"\r\n", 1)[0].split(b" ", 2)
                probe_request = (
                    len(request_line) == 3
                    and request_line[0] == b"GET"
                    and request_line[1].split(b"?", 1)[0] == SECURE_COOKIE_PROBE_PATH.encode("ascii")
                )
                if probe_request and self._probe_html is not None:
                    response = (
                        b"HTTP/1.1 200 OK\r\n"
                        b"Content-Type: text/html; charset=utf-8\r\n"
                        b"Cache-Control: no-store\r\n"
                        b"Connection: close\r\n"
                        + f"Content-Length: {len(self._probe_html)}\r\n\r\n".encode("ascii")
                        + self._probe_html
                    )
                    tls_client.sendall(response)
                    return

                if self._expected_host_header is not None:
                    host_values = [
                        value.strip()
                        for line in headers.split(b"\r\n")[1:-2]
                        for name, separator, value in [line.partition(b":")]
                        if separator and name.strip().lower() == b"host"
                    ]
                    require(len(host_values) == 1
                            and host_values[0].lower() == self._expected_host_header.lower(),
                            "Android public HTTPS probe requires its exact MagicDNS Host header")
                    headers = normalize_guest_host_header(
                        headers, host_header=self._expected_host_header)
                else:
                    headers = normalize_guest_host_header(headers)
                if self._upstream_unix_path is None:
                    upstream = socket.create_connection((GUEST_IP, 8081), timeout=5)
                else:
                    upstream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                    upstream.settimeout(5)
                    upstream.connect(str(self._upstream_unix_path))
                upstream.settimeout(15)
                upstream.sendall(headers)
                if remainder:
                    upstream.sendall(remainder)

                def client_to_guest() -> None:
                    try:
                        while True:
                            data = tls_client.recv(65536)
                            if not data:
                                break
                            upstream.sendall(data)
                    except OSError:
                        pass
                    finally:
                        try:
                            upstream.shutdown(socket.SHUT_WR)
                        except OSError:
                            pass

                pump = threading.Thread(target=client_to_guest, daemon=True)
                pump.start()
                try:
                    if self._anonymous_public_reader:
                        response_headers, response_remainder = self._read_headers(upstream)
                        if not response_headers:
                            return
                        if has_http_header(response_headers, b"set-cookie"):
                            tls_client.sendall(
                                b"HTTP/1.1 502 Bad Gateway\r\nCache-Control: no-store\r\n"
                                b"Content-Length: 0\r\nConnection: close\r\n\r\n"
                            )
                            return
                        tls_client.sendall(response_headers)
                        if response_remainder:
                            tls_client.sendall(response_remainder)
                    while True:
                        data = upstream.recv(65536)
                        if not data:
                            break
                        tls_client.sendall(data)
                except OSError:
                    pass
                pump.join(timeout=1)
        except (HarnessError, OSError, ssl.SSLError):
            # Never log HTTP bodies, invitation material, or browser cookies.
            return
        finally:
            if upstream is not None:
                try:
                    upstream.close()
                except OSError:
                    pass
            try:
                client.close()
            except OSError:
                pass


class LoopbackHttpProbeProxy:
    """Temporary loopback-only HTTP bridge into a disposable guest relay."""

    def __init__(self, upstream_unix_path: Path) -> None:
        self._upstream_unix_path = upstream_unix_path
        self._listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self._listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            self._listener.bind((ANDROID_PUBLIC_HTTP_BIND_HOST, 0))
            self._listener.listen(8)
            self._listener.settimeout(0.2)
        except OSError:
            self._listener.close()
            raise
        address = self._listener.getsockname()
        require(address[0] == ANDROID_PUBLIC_HTTP_BIND_HOST,
                "Android public HTTP listener did not bind loopback")
        self.port = int(address[1])
        self.bind_host = str(address[0])
        self._stopping = threading.Event()
        self._lock = threading.Lock()
        self._active_sockets: set[socket.socket] = set()
        self._workers: set[threading.Thread] = set()
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self) -> "LoopbackHttpProbeProxy":
        self._thread.start()
        return self

    def __exit__(self, _kind: object, _value: object, _traceback: object) -> None:
        self._stopping.set()
        try:
            self._listener.close()
        except OSError:
            pass
        with self._lock:
            active_sockets = tuple(self._active_sockets)
        for connection in active_sockets:
            try:
                connection.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            try:
                connection.close()
            except OSError:
                pass
        self._thread.join(timeout=2)
        with self._lock:
            workers = tuple(self._workers)
        for worker in workers:
            worker.join(timeout=2)

    @staticmethod
    def _read_headers(stream: socket.socket) -> tuple[bytes, bytes]:
        data = bytearray()
        while b"\r\n\r\n" not in data:
            chunk = stream.recv(min(4096, 65536 - len(data)))
            if not chunk:
                return b"", b""
            data.extend(chunk)
            if len(data) >= 65536 and b"\r\n\r\n" not in data:
                raise OSError("HTTP probe headers exceeded the limit")
        end = data.index(b"\r\n\r\n") + 4
        return bytes(data[:end]), bytes(data[end:])

    @staticmethod
    def _send_error(client: socket.socket, status: int, reason: str) -> None:
        response = (
            f"HTTP/1.1 {status} {reason}\r\n"
            "Cache-Control: no-store\r\n"
            "Connection: close\r\n"
            "Content-Length: 0\r\n\r\n"
        ).encode("ascii")
        try:
            client.sendall(response)
        except OSError:
            pass

    def _add_socket(self, connection: socket.socket) -> bool:
        with self._lock:
            if self._stopping.is_set():
                return False
            self._active_sockets.add(connection)
            return True

    def _remove_socket(self, connection: socket.socket) -> None:
        with self._lock:
            self._active_sockets.discard(connection)

    def _serve(self) -> None:
        while not self._stopping.is_set():
            try:
                client, _address = self._listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            worker = threading.Thread(target=self._handle_worker, args=(client,), daemon=True)
            with self._lock:
                if self._stopping.is_set():
                    client.close()
                    return
                self._active_sockets.add(client)
                self._workers.add(worker)
            worker.start()

    def _handle_worker(self, client: socket.socket) -> None:
        try:
            self._handle(client)
        finally:
            self._remove_socket(client)
            with self._lock:
                self._workers.discard(threading.current_thread())

    def _handle(self, client: socket.socket) -> None:
        upstream: socket.socket | None = None
        try:
            client.settimeout(10)
            request_headers, remainder = self._read_headers(client)
            if not request_headers:
                return
            request_line = request_headers.split(b"\r\n", 1)[0].split(b" ")
            if request_line and request_line[0] not in (b"GET", b"HEAD"):
                self._send_error(client, 405, "Method Not Allowed")
                return
            if any(has_http_header(request_headers, name) for name in (
                b"cookie", b"authorization", b"proxy-authorization",
            )):
                self._send_error(client, 403, "Forbidden")
                return
            if remainder or has_http_header(request_headers, b"content-length") \
                    or has_http_header(request_headers, b"transfer-encoding"):
                self._send_error(client, 400, "Bad Request")
                return
            try:
                request_headers = normalize_loopback_guest_host_header(request_headers)
            except HarnessError:
                self._send_error(client, 400, "Bad Request")
                return

            upstream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            upstream.settimeout(5)
            upstream.connect(str(self._upstream_unix_path))
            if not self._add_socket(upstream):
                return
            upstream.settimeout(15)
            upstream.sendall(request_headers)
            upstream.shutdown(socket.SHUT_WR)
            response_headers, response_remainder = self._read_headers(upstream)
            if not response_headers:
                return
            if has_http_header(response_headers, b"set-cookie") \
                    or has_http_header(response_headers, b"set-cookie2"):
                self._send_error(client, 502, "Bad Gateway")
                return
            client.sendall(response_headers)
            if response_remainder:
                client.sendall(response_remainder)
            while True:
                data = upstream.recv(65536)
                if not data:
                    break
                client.sendall(data)
        except (HarnessError, OSError):
            # Do not log browser request bodies or any cookie values.
            return
        finally:
            if upstream is not None:
                self._remove_socket(upstream)
                try:
                    upstream.close()
                except OSError:
                    pass
            self._remove_socket(client)
            try:
                client.close()
            except OSError:
                pass


def _normalized_ip(value: str) -> str:
    try:
        return str(ipaddress.ip_address(value))
    except ValueError:
        return value


def _is_root_unix_peer(client: socket.socket) -> bool:
    try:
        _pid, uid, _gid = struct.unpack("3i", client.getsockopt(
            socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i")))
    except (OSError, struct.error):
        return False
    return uid == 0


class UnixSocketGuestRelay:
    """Private one-socket bridge from the host HTTPS proxy into the guest netns."""

    def __init__(self, path: Path) -> None:
        require(not path.exists() and not path.is_symlink(),
                "Android relay socket path already exists")
        require(len(os.fsencode(path)) < 100, "Android relay socket path is too long")
        self.path = path
        self._listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._listener.bind(str(path))
        os.chmod(path, 0o600)
        self._listener.listen(4)
        self._listener.settimeout(0.2)
        self._stopping = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self) -> "UnixSocketGuestRelay":
        self._thread.start()
        return self

    def __exit__(self, _kind: object, _value: object, _traceback: object) -> None:
        self._stopping.set()
        try:
            self._listener.close()
        except OSError:
            pass
        self._thread.join(timeout=2)
        try:
            self.path.unlink()
        except FileNotFoundError:
            pass

    def _serve(self) -> None:
        while not self._stopping.is_set():
            try:
                client, _address = self._listener.accept()
            except socket.timeout:
                continue
            except OSError:
                return
            if not _is_root_unix_peer(client):
                client.close()
                continue
            threading.Thread(target=self._handle, args=(client,), daemon=True).start()

    @staticmethod
    def _handle(client: socket.socket) -> None:
        upstream: socket.socket | None = None
        try:
            client.settimeout(10)
            upstream = socket.create_connection((GUEST_IP, 8081), timeout=5)
            upstream.settimeout(15)

            def client_to_guest() -> None:
                try:
                    while True:
                        data = client.recv(65536)
                        if not data:
                            break
                        upstream.sendall(data)
                except OSError:
                    pass
                finally:
                    try:
                        upstream.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass

            pump = threading.Thread(target=client_to_guest, daemon=True)
            pump.start()
            try:
                while True:
                    data = upstream.recv(65536)
                    if not data:
                        break
                    client.sendall(data)
            except OSError:
                pass
            pump.join(timeout=1)
        except OSError:
            return
        finally:
            if upstream is not None:
                upstream.close()
            client.close()


class ProbeResultParser(HTMLParser):
    """Extract only the deliberately sanitized browser assertion result."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self._capturing = False
        self._result: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        if tag == "pre" and dict(attrs).get("id") == "reader-e2e-result":
            self._capturing = True

    def handle_endtag(self, tag: str) -> None:
        if tag == "pre" and self._capturing:
            self._capturing = False

    def handle_data(self, data: str) -> None:
        if self._capturing:
            self._result.append(data)

    def result(self) -> dict[str, object]:
        require(bool(self._result), "Chrome secure-cookie probe returned no assertion result")
        try:
            value = json.loads("".join(self._result))
        except (TypeError, json.JSONDecodeError) as error:
            raise HarnessError("Chrome secure-cookie probe returned an invalid assertion result") from error
        require(isinstance(value, dict), "Chrome secure-cookie probe returned an invalid assertion result")
        return value


def resolve_chrome(path: Path | None) -> Path:
    candidate = str(path) if path is not None else shutil.which("google-chrome")
    require(candidate is not None, "opt-in Chrome probe requires an already-installed Google Chrome executable")
    try:
        resolved = Path(candidate).resolve(strict=True)
    except OSError as error:
        raise HarnessError("cannot inspect the installed Google Chrome executable") from error
    return regular_file(resolved, "Google Chrome executable", executable=True)


def validate_trusted_openssl_metadata(
    file_metadata: os.stat_result,
    parent_metadata: Iterable[os.stat_result],
) -> None:
    """Require a root-controlled OpenSSL binary and path before root executes it."""
    require(stat.S_ISREG(file_metadata.st_mode),
            "OpenSSL executable must be a regular file")
    require(file_metadata.st_uid == 0,
            "OpenSSL executable must be owned by root")
    require(file_metadata.st_mode & (stat.S_IWGRP | stat.S_IWOTH) == 0,
            "OpenSSL executable must not be group- or world-writable")
    for metadata in parent_metadata:
        require(stat.S_ISDIR(metadata.st_mode) and metadata.st_uid == 0,
                "OpenSSL executable path must use root-owned directories")
        mode = stat.S_IMODE(metadata.st_mode)
        require(mode & (stat.S_IWGRP | stat.S_IWOTH) == 0
                or mode & stat.S_ISVTX != 0,
                "OpenSSL executable path must not include an untrusted writable directory")


def resolve_openssl() -> Path:
    candidate = shutil.which("openssl")
    require(candidate is not None, "opt-in Chrome probe requires an already-installed OpenSSL executable")
    try:
        resolved = Path(candidate).resolve(strict=True)
    except OSError as error:
        raise HarnessError("cannot inspect the installed OpenSSL executable") from error
    resolved = regular_file(resolved, "OpenSSL executable", executable=True)
    try:
        metadata = resolved.stat()
        parent_metadata = [parent.stat() for parent in resolved.parents]
    except OSError as error:
        raise HarnessError("cannot verify the trusted OpenSSL executable path") from error
    validate_trusted_openssl_metadata(metadata, parent_metadata)
    return resolved


def derived_session_token_for_redaction(session_id: str, session_secret: str) -> str:
    digest = hashlib.sha256(
        b"private-reader-browser-session-v1\0"
        + session_id.encode("ascii") + b"\0" + session_secret.encode("ascii")
    ).hexdigest()
    return "browser-session-" + digest


def chrome_probe_command(chrome: Path, profile: Path, origin: str) -> list[str]:
    return [
        str(chrome),
        "--headless",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-sync",
        "--disable-extensions",
        "--no-first-run",
        "--no-default-browser-check",
        "--ignore-certificate-errors",
        "--host-resolver-rules=MAP reader.test 127.0.0.1",
        f"--user-data-dir={profile}",
        "--virtual-time-budget=10000",
        "--timeout=15000",
        "--dump-dom",
        origin,
    ]


def verify_secure_cookie_browser(session_material: BrowserSessionMaterial, work: Path,
                                 chrome: Path, openssl: Path,
                                 browser_uid: int, browser_gid: int,
                                 sensitive_values: list[str],
                                 cookie_name: str = DEFAULT_SESSION_COOKIE_NAME) -> list[str]:
    invitation = session_material.invitation
    session_id = session_material.session_id
    session_secret = session_material.session_secret
    probe_html = browser_probe_html(invitation, session_id, session_secret, cookie_name)
    certificate = work / "browser-probe-cert.pem"
    private_key = work / "browser-probe-key.pem"
    run_private(
        [openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=reader.test", "-addext", "subjectAltName=DNS:reader.test",
         "-keyout", private_key, "-out", certificate],
        "create temporary browser TLS certificate",
        timeout=30,
    )
    os.chmod(certificate, 0o600)
    os.chmod(private_key, 0o600)
    # Keep browser state on the selected scratch filesystem. Its parent stays
    # traversable so the unprivileged Chrome identity can reach the private
    # profile directory prepared below it.
    with tempfile.TemporaryDirectory(prefix="reader-hermit-browser-", dir=work.parent) as browser_temp:
        browser_root = Path(browser_temp)
        profile, chrome_home, chrome_tmp = prepare_browser_directories(
            browser_root, browser_uid, browser_gid)
        with LoopbackTlsProbeProxy(certificate, private_key, probe_html) as proxy:
            origin = f"https://reader.test:{proxy.port}"
            command = chrome_probe_command(
                chrome, profile, f"{origin}{SECURE_COOKIE_PROBE_PATH}")
            process: subprocess.Popen[bytes] | None = None
            try:
                process = subprocess.Popen(
                    command,
                    env=clean_env({
                        "HOME": str(chrome_home),
                        "TMPDIR": str(chrome_tmp),
                        "XDG_CONFIG_HOME": str(chrome_home),
                        "XDG_CACHE_HOME": str(chrome_home),
                        "DBUS_SESSION_BUS_ADDRESS": "unix:path=/dev/null",
                    }),
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL,
                    cwd=browser_root,
                    start_new_session=True,
                    **browser_process_options(browser_uid, browser_gid),
                )
                try:
                    output, _unused = process.communicate(timeout=25)
                except subprocess.TimeoutExpired as error:
                    stop_process_group(process)
                    raise HarnessError("Chrome secure-cookie probe timed out") from error
            except OSError as error:
                raise HarnessError("Chrome secure-cookie probe could not complete") from error
            finally:
                if process is not None:
                    stop_process_group(process)
            require(process is not None and process.returncode == 0,
                    "Chrome secure-cookie probe failed")
            try:
                rendered = output.decode("utf-8")
            except UnicodeDecodeError as error:
                raise HarnessError("Chrome secure-cookie probe returned invalid page output") from error
            parser = ProbeResultParser()
            parser.feed(rendered)
            assertions = parser.result()

    require(assertions.get("secure_context") is True,
            "Chrome did not report a secure HTTPS context")
    require(assertions.get("complete") is True,
            "Chrome secure-cookie probe did not finish its asynchronous checks")
    require(assertions.get("exchange_status") == 204,
            "Chrome browser invitation exchange did not return 204")
    require(assertions.get("authenticated_status") == 204,
            "Chrome did not send its session cookie on the authenticated GET")
    require(assertions.get("cookie_visible_to_document") is False,
            "Chrome exposed the HttpOnly session cookie to document.cookie")
    return [
        "Chrome reported a secure HTTPS context for the disposable probe origin",
        "Chrome retried the redeemed browser invitation with the same session identity",
        "Chrome automatically sent the Secure session cookie on an authenticated GET",
        "document.cookie did not expose the HttpOnly session cookie",
    ]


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


def wait_for_boot(process: subprocess.Popen[bytes], log_path: Path, timeout: int,
                  log_offset: int = 0) -> bytes:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with log_path.open("rb") as log_file:
                log_file.seek(log_offset)
                log = log_file.read()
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


def verify_http_routes(*, public_reader: bool = False) -> list[str]:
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

    checks.extend(verify_print_route(public_reader=public_reader))

    return checks


def post_print_probe(extra_headers: dict[str, str]) -> int:
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
    try:
        connection.request(
            "POST",
            "/api/print/v1/render",
            body=b"{}",
            headers={
                "Host": "reader.test",
                "Content-Type": "application/json",
                **extra_headers,
            },
        )
        response = connection.getresponse()
        response.read(1)
        return response.status
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not verify PDF render route") from error
    finally:
        connection.close()


def verify_print_route(*, public_reader: bool = False) -> list[str]:
    print_cases = (
        (
            PUBLIC_LOOPBACK_PROVENANCE_HEADERS,
            400,
            "same-origin public print request without cookie reached request validation",
            "loopback same-origin public print request without cookie reached payload validation: 400",
        ),
        (
            {"Host": "127.0.0.1"},
            403,
            "public print route accepted a request without browser provenance",
            "loopback public print request without same-origin provenance: 403",
        ),
    ) if public_reader else (
        (
            {},
            401,
            "PDF render route did not reject a request without a Reader session",
            "HTTP POST /api/print/v1/render without session: 401",
        ),
    )
    checks: list[str] = []
    for headers, expected_status, failure, label in print_cases:
        status = post_print_probe(headers)
        require(status == expected_status,
                f"{failure}: got {status}, expected {expected_status}")
        checks.append(label)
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


def browser_session_post(body: bytes) -> tuple[int, str | None]:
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
                **BROWSER_PROVENANCE_HEADERS,
            },
        )
        response = connection.getresponse()
        response.read(1)
        return response.status, response.getheader("Set-Cookie")
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not POST a same-origin browser session request") from error
    finally:
        connection.close()


def browser_session_exchange(invitation: str, session_id: str, session_secret: str,
                             cookie_name: str = DEFAULT_SESSION_COOKIE_NAME) -> str:
    body = json.dumps({
        "invitation": invitation,
        "session_id": session_id,
        "session_secret": session_secret,
    }, separators=(",", ":")).encode("ascii")
    status, cookie = browser_session_post(body)
    require(status == 204,
            f"browser session exchange returned {status}, expected 204")
    token = parse_browser_session_cookie(cookie, cookie_name)
    require(token is not None,
            "browser session cookie is missing its required security attributes")
    return token


def parse_browser_session_cookie(
    cookie: str | None,
    cookie_name: str = DEFAULT_SESSION_COOKIE_NAME,
) -> str | None:
    """Return the session token only when exact Set-Cookie attributes are present."""
    if cookie is None:
        return None
    if not valid_session_cookie_name(cookie_name):
        return None
    parts = cookie.split(";")
    match = re.fullmatch(
        rf"{re.escape(cookie_name)}=(browser-session-[0-9a-f]{{64}})",
        parts[0].strip(),
    )
    if match is None:
        return None
    attributes: dict[str, str | None] = {}
    for raw_attribute in parts[1:]:
        raw_attribute = raw_attribute.strip()
        if not raw_attribute:
            return None
        name, separator, value = raw_attribute.partition("=")
        name = name.strip().lower()
        if not name or name in attributes:
            return None
        attributes[name] = value.strip() if separator else None
    if attributes.get("path") != "/":
        return None
    if attributes.get("secure", "missing") is not None:
        return None
    if attributes.get("httponly", "missing") is not None:
        return None
    same_site = attributes.get("samesite")
    if same_site is None or same_site.casefold() != "strict":
        return None
    return match.group(1)


def authenticated_get(path: str, cookie: str, label: str,
                      content_type: str, body_limit: int = 16 * 1024 * 1024,
                      *, cookie_name: str = DEFAULT_SESSION_COOKIE_NAME) -> bytes:
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=10)
    try:
        connection.request(
            "GET",
            path,
            headers={
                "Host": "reader.test",
                "Accept": content_type,
                "Cookie": f"{cookie_name}={cookie}",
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


def browser_session_status(cookie: str, *,
                           cookie_name: str = DEFAULT_SESSION_COOKIE_NAME) -> int:
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
    try:
        connection.request(
            "GET",
            "/api/private-reader/web/session",
            headers={"Host": "reader.test", "Cookie": f"{cookie_name}={cookie}"},
        )
        response = connection.getresponse()
        response.read(1)
        return response.status
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not verify browser session status") from error
    finally:
        connection.close()


def public_reader_session_status() -> tuple[int, str | None]:
    """Check the public session endpoint without sending a cookie or invite."""
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=5)
    try:
        connection.request(
            "GET",
            "/api/private-reader/web/session",
            headers={"Host": "reader.test"},
        )
        response = connection.getresponse()
        response.read(1)
        return response.status, response.getheader("X-Private-Reader-Access-Mode")
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not verify public Reader session status") from error
    finally:
        connection.close()


def public_reader_rate_limit_probe(forwarded_client_ip: str) -> tuple[int, str | None]:
    """Probe one synthetic client through the isolated trusted TAP peer."""
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=3)
    try:
        connection.request(
            "GET",
            "/api/private-reader/web/session",
            headers={
                "Host": "reader.test",
                "X-Forwarded-For": forwarded_client_ip,
            },
        )
        response = connection.getresponse()
        response.read(1)
        return response.status, response.getheader("Retry-After")
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError("could not verify public Reader rate limiting") from error
    finally:
        connection.close()


def public_get(path: str, label: str, content_type: str,
               body_limit: int = 16 * 1024 * 1024) -> bytes:
    """Fetch an allowlisted public route without a Cookie header."""
    connection = http.client.HTTPConnection(GUEST_IP, 8081, timeout=10)
    try:
        connection.request(
            "GET",
            path,
            headers={"Host": "reader.test", "Accept": content_type},
        )
        response = connection.getresponse()
        body = response.read(body_limit + 1)
        require(response.status == 200,
                f"anonymous public {label} returned {response.status}, expected 200")
        require(response.getheader("Content-Type", "").split(";", 1)[0] == content_type,
                f"anonymous public {label} returned an unexpected content type")
        require(0 < len(body) <= body_limit,
                f"anonymous public {label} response is empty or exceeds its limit")
        return body
    except (OSError, http.client.HTTPException) as error:
        raise HarnessError(f"could not fetch anonymous public {label}") from error
    finally:
        connection.close()


def verify_public_reader_data(stage: str = "") -> list[str]:
    prefix = f"{stage} " if stage else ""
    config_bytes = public_get(
        "/reader-data/private-reader-config.json",
        f"{prefix}PWA bootstrap config",
        "application/json",
        body_limit=1_024,
    )
    try:
        config = json.loads(config_bytes)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError(f"{prefix}public PWA bootstrap config is not valid JSON") from error
    require(
        isinstance(config, dict)
        and config.get("schema") == 1
        and isinstance(config.get("library_pins_sha256"), str)
        and re.fullmatch(r"[a-f0-9]{64}", config["library_pins_sha256"]) is not None,
        f"{prefix}public PWA bootstrap config has an invalid shape",
    )

    pins_bytes = public_get(
        "/reader-data/library-pins.json",
        f"{prefix}PWA library pins",
        "application/json",
        body_limit=8_000_000,
    )
    require(
        hashlib.sha256(pins_bytes).hexdigest() == config["library_pins_sha256"],
        f"{prefix}public PWA pin manifest does not match its bootstrap digest",
    )
    try:
        pins = json.loads(pins_bytes)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError(f"{prefix}public PWA pin manifest is not valid JSON") from error
    require(
        isinstance(pins, dict)
        and pins.get("schema") == 1
        and isinstance(pins.get("works"), list)
        and isinstance(pins.get("catalog_sha256"), str)
        and re.fullmatch(r"[a-f0-9]{64}", pins["catalog_sha256"]) is not None,
        f"{prefix}public PWA pin manifest has an invalid shape",
    )

    catalog = public_get("/api/catalog.json", f"{prefix}pinned catalog", "application/json")
    try:
        catalog_root = json.loads(catalog)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError(f"{prefix}public pinned catalog is not valid JSON") from error
    require(
        isinstance(catalog_root, dict)
        and catalog_root.get("schema") == 1
        and catalog_root.get("kind") == "root",
        f"{prefix}public pinned catalog root has an invalid shape",
    )

    library = public_get(
        "/library-data.js", f"{prefix}PWA library", "application/javascript",
        body_limit=3_000_000)
    require(
        hashlib.sha256(library).hexdigest() == pins["catalog_sha256"],
        f"{prefix}public PWA library does not match its pinned catalog digest",
    )
    require(library.startswith(b"var DJANGO_DATA_VARS = ") and library.rstrip().endswith(b";"),
            f"{prefix}public PWA library response has an invalid shape")

    work_pin = next((
        work for work in pins["works"]
        if isinstance(work, dict)
        and isinstance(work.get("title"), str)
        and isinstance(work.get("key"), str)
        and re.fullmatch(r"[a-f0-9]{24}", work["key"]) is not None
        and isinstance(work.get("sha256"), str)
        and re.fullmatch(r"[a-f0-9]{64}", work["sha256"]) is not None
    ), None)
    require(work_pin is not None, f"{prefix}public PWA pins contain no valid work metadata pin")
    metadata_bytes = public_get(
        f"/reader-data/library/{work_pin['key']}.json",
        f"{prefix}pinned work metadata",
        "application/json",
        body_limit=12_000_000,
    )
    require(
        hashlib.sha256(metadata_bytes).hexdigest() == work_pin["sha256"],
        f"{prefix}public work metadata does not match its pinned digest",
    )
    try:
        metadata = json.loads(metadata_bytes)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError(f"{prefix}public pinned work metadata is not valid JSON") from error
    require(
        isinstance(metadata, dict)
        and metadata.get("title") == work_pin["title"]
        and isinstance(metadata.get("sections"), list)
        and isinstance(metadata.get("versions"), list),
        f"{prefix}public pinned work metadata has an invalid shape",
    )
    section = next((
        item for item in metadata["sections"]
        if isinstance(item, dict)
        and isinstance(item.get("ref"), str)
        and item["ref"]
        and isinstance(item.get("versions"), list)
        and item["versions"]
    ), None)
    require(section is not None, f"{prefix}public pinned work metadata has no readable section")
    require(len(section["versions"]) <= 13,
            f"{prefix}public pinned section has too many edition pins")
    pinned_editions: list[dict[str, object]] = []
    for edition_pin in section["versions"]:
        require(isinstance(edition_pin, dict),
                f"{prefix}public pinned section has an invalid edition pin")
        edition_index = edition_pin.get("v")
        if isinstance(edition_index, str) and edition_index.isdecimal():
            edition_index = int(edition_index)
        require(
            isinstance(edition_index, int)
            and not isinstance(edition_index, bool)
            and 0 <= edition_index < len(metadata["versions"])
            and isinstance(edition_pin.get("sha256"), str)
            and re.fullmatch(r"[a-f0-9]{64}", edition_pin["sha256"]) is not None,
            f"{prefix}public pinned section refers to an invalid edition pin",
        )
        edition = metadata["versions"][edition_index]
        require(isinstance(edition, dict),
                f"{prefix}public pinned work has an invalid edition record")
        pinned_editions.append(edition)

    request_versions = section.get("request_versions")
    if isinstance(request_versions, list) and request_versions:
        require(
            len(request_versions) <= 13
            and len(request_versions) == len(pinned_editions)
            and all(isinstance(value, str) and len(value) <= 512 for value in request_versions),
            f"{prefix}public pinned section has invalid exact-edition requests",
        )
    else:
        request_versions = []
        for edition in pinned_editions:
            request = edition.get("request")
            if not isinstance(request, str):
                language = edition.get("language")
                edition_name = edition.get("edition")
                require(isinstance(language, str) and isinstance(edition_name, str),
                        f"{prefix}public pinned edition has no API request identity")
                request = f"{language}|{edition_name}"
            require(len(request) <= 512,
                    f"{prefix}public pinned edition request is too long")
            request_versions.append(request)
    require(bool(request_versions), f"{prefix}public pinned section has no exact-edition requests")

    reference = section.get("request")
    if not isinstance(reference, str):
        reference = section["ref"]
    require(
        isinstance(reference, str)
        and bool(reference)
        and len(reference) <= 360
        and "/" not in reference,
        f"{prefix}public pinned section has an invalid API reference",
    )
    encoded_reference = quote(reference.replace(" ", "_"), safe="")
    query = urlencode([
        ("fill_in_missing_segments", "0"),
        *(("version", version) for version in request_versions),
    ])
    passage_path = f"/api/v3/texts/{encoded_reference}?{query}"
    passage = public_get(
        passage_path,
        f"{prefix}real passage",
        "application/json",
        body_limit=12_000_000,
    )
    try:
        passage_value = json.loads(passage)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError(f"{prefix}public real passage is not valid JSON") from error
    require(
        isinstance(passage_value, dict)
        and passage_value.get("ref") == section["ref"]
        and passage_value.get("indexTitle") == metadata["title"]
        and passage_value.get("isSpanning") is False
        and isinstance(passage_value.get("versions"), list)
        and len(passage_value["versions"]) == len(section["versions"]),
        f"{prefix}public passage response does not match its pinned metadata",
    )
    return [
        f"{prefix}anonymous public PWA bootstrap config: 200 application/json",
        f"{prefix}anonymous public PWA pin manifest: 200, digest matched",
        f"{prefix}anonymous public pinned catalog: 200 application/json",
        f"{prefix}anonymous public PWA library: 200, digest matched",
        f"{prefix}anonymous public work metadata: 200, digest matched",
        f"{prefix}anonymous public passage matching pinned metadata: 200 application/json",
    ]


def verify_public_reader_access(stage: str = "") -> list[str]:
    prefix = f"{stage} " if stage else ""
    status, access_mode = public_reader_session_status()
    require(status == 204,
            f"{prefix}public session status returned {status}, expected 204 without a cookie")
    require(access_mode == "public",
            f"{prefix}public session status did not identify public access mode")
    return [
        f"{prefix}public session status without cookie: 204, access mode public",
        *verify_public_reader_data(stage),
    ]


def verify_public_reader_rate_limit() -> list[str]:
    """Exhaust one forwarded client's bucket and check an independent one."""
    with ThreadPoolExecutor(max_workers=PUBLIC_RATE_LIMIT_TEST_WORKERS) as executor:
        results = list(executor.map(
            lambda _index: public_reader_rate_limit_probe(PUBLIC_RATE_LIMIT_TEST_CLIENT),
            range(PUBLIC_RATE_LIMIT_TEST_REQUESTS),
        ))

    require(all(status in (204, 429) for status, _retry_after in results),
            "public Reader rate-limit probe returned an unexpected status")
    limited = [retry_after for status, retry_after in results if status == 429]
    require(bool(limited),
            "public Reader rate-limit probe did not exceed the 90-request burst")
    require(
        all(retry_after is not None and re.fullmatch(r"[1-9][0-9]*", retry_after)
            for retry_after in limited),
        "public Reader rate-limit response did not include a positive Retry-After value",
    )

    other_status, other_retry_after = public_reader_rate_limit_probe(
        PUBLIC_RATE_LIMIT_TEST_OTHER_CLIENT)
    require(other_status == 204 and other_retry_after is None,
            "a separate forwarded public client did not receive its own rate-limit bucket")
    retry_after = limited[0]
    return [
        f"anonymous public rate-limit burst: HTTP 429 with Retry-After {retry_after}",
        "anonymous public rate-limit forwarded-client isolation: separate client returned 204",
    ]


def verify_authenticated_reader_data(cookie: str, stage: str = "", *,
                                      cookie_name: str = DEFAULT_SESSION_COOKIE_NAME) -> list[str]:
    prefix = f"{stage} " if stage else ""
    catalog = authenticated_get(
        "/api/catalog.json", cookie, f"{prefix}pinned catalog", "application/json",
        cookie_name=cookie_name)
    try:
        catalog_root = json.loads(catalog)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError(f"{prefix}authenticated pinned catalog is not valid JSON") from error
    require(
        isinstance(catalog_root, dict)
        and catalog_root.get("schema") == 1
        and catalog_root.get("kind") == "root",
        f"{prefix}authenticated pinned catalog root has an invalid shape",
    )

    library = authenticated_get(
        "/library-data.js", cookie, f"{prefix}PWA library", "application/javascript",
        cookie_name=cookie_name)
    require(library.startswith(b"var DJANGO_DATA_VARS = ") and library.rstrip().endswith(b";"),
            f"{prefix}authenticated PWA library response has an invalid shape")

    passage = authenticated_get(
        "/api/v3/texts/Genesis%201%3A1?version=hebrew&version=english",
        cookie,
        f"{prefix}real passage",
        "application/json",
        body_limit=2 * 1024 * 1024,
        cookie_name=cookie_name,
    )
    try:
        passage_value = json.loads(passage)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise HarnessError(f"{prefix}authenticated real passage is not valid JSON") from error
    require(
        isinstance(passage_value, dict)
        and isinstance(passage_value.get("versions"), list)
        and bool(passage_value["versions"]),
        f"{prefix}authenticated real passage response has no text versions",
    )
    return [
        f"{prefix}authenticated pinned catalog: 200 application/json",
        f"{prefix}authenticated PWA library: 200 application/javascript",
        f"{prefix}authenticated real passage: 200 application/json",
    ]


def verify_restarted_browser_session(
    cookie: str,
    *,
    cookie_name: str = DEFAULT_SESSION_COOKIE_NAME,
) -> list[str]:
    require(browser_session_status(cookie, cookie_name=cookie_name) == 204,
            "redeemed browser session did not survive the guest restart")
    return [
        "post-restart browser session status: 204",
        *verify_authenticated_reader_data(cookie, stage="post-restart", cookie_name=cookie_name),
    ]


def verify_restarted_public_reader() -> list[str]:
    return verify_public_reader_access(stage="post-restart")


def verify_authenticated_browser_routes(
    invite_path: Path,
    sensitive_values: list[str] | None = None,
    *,
    cookie_name: str = DEFAULT_SESSION_COOKIE_NAME,
) -> tuple[list[str], BrowserSessionMaterial]:
    invitation = read_private_browser_invite(invite_path)
    session_id = secrets.token_hex(16)
    session_secret = secrets.token_hex(32)
    if sensitive_values is not None:
        sensitive_values.extend((
            invitation,
            session_id,
            session_secret,
            derived_session_token_for_redaction(session_id, session_secret),
        ))
    cookie = browser_session_exchange(invitation, session_id, session_secret, cookie_name)
    if sensitive_values is not None:
        sensitive_values.append(cookie)
    require(browser_session_status(cookie, cookie_name=cookie_name) == 204,
            "redeemed browser session did not return 204")
    read_checks = verify_authenticated_reader_data(cookie, cookie_name=cookie_name)

    replay_id = secrets.token_hex(16)
    replay_secret = secrets.token_hex(32)
    if sensitive_values is not None:
        sensitive_values.extend((
            replay_id,
            replay_secret,
            derived_session_token_for_redaction(replay_id, replay_secret),
        ))
    replay_body = json.dumps({
        "invitation": invitation,
        "session_id": replay_id,
        "session_secret": replay_secret,
    }, separators=(",", ":")).encode("ascii")
    replay_status, _unused_cookie = browser_session_post(replay_body)
    require(replay_status == 401,
            f"browser invite replay returned {replay_status}, expected 401")
    require(browser_session_status(cookie, cookie_name=cookie_name) == 204,
            "browser invite replay changed the original session")
    return ([
        "browser session POST/GET contract: 204",
        *read_checks,
        "browser invite replay with a different session secret: 401",
    ], BrowserSessionMaterial(invitation, session_id, session_secret, cookie))


def stop_process_group(process: subprocess.Popen[bytes], *,
                       interrupt_timeout: float = 12,
                       terminate_timeout: float = 5) -> None:
    if process.poll() is not None:
        return
    try:
        os.killpg(process.pid, signal.SIGINT)
        process.wait(timeout=interrupt_timeout)
        return
    except (ProcessLookupError, subprocess.TimeoutExpired):
        pass
    try:
        os.killpg(process.pid, signal.SIGTERM)
        process.wait(timeout=terminate_timeout)
        return
    except (ProcessLookupError, subprocess.TimeoutExpired):
        pass
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait(timeout=5)


def result_gates(
    passed: Iterable[str] = (),
    *,
    public_reader: bool = False,
) -> list[dict[str, str]]:
    passed_ids = set(passed)
    return [
        {
            "id": gate,
            "status": (
                "passed" if gate in passed_ids
                else "not_applicable" if gate in NOT_APPLICABLE_GATES
                else "not_run"
            ),
            "reason": (
                "verified by the isolated HTTPS Chrome probe"
                if gate in VERIFIED_BROWSER_GATES and gate in passed_ids
                else "host HTTPS listener and isolated relay were ready; no Android request was recorded"
                if gate in VERIFIED_ANDROID_PROBE_GATES and gate in passed_ids
                else "loopback HTTP listener and isolated relay were ready; no Android request was recorded"
                if gate in VERIFIED_ANDROID_PUBLIC_HTTP_PROBE_GATES and gate in passed_ids
                else "tailnet HTTPS listener was bound to tailscale0 and filtered to one Android peer; no Android request was recorded"
                if gate in VERIFIED_ANDROID_PUBLIC_HTTPS_PROBE_GATES and gate in passed_ids
                else "verified after guest stop/start without a browser session in public mode"
                if public_reader and gate in VERIFIED_RESTART_GATES and gate in passed_ids
                else "verified after guest stop/start with the same browser session"
                if gate in VERIFIED_RESTART_GATES and gate in passed_ids
                else "verified by the isolated HTTP smoke" if gate in passed_ids
                else "Hermit is a unikernel; guest Linux seccomp is not applicable."
                if gate in NOT_APPLICABLE_GATES else why
            ),
        }
        for gate, why in GATE_REASONS
    ]


def unrun_gate_count(passed: Iterable[str] = (), *, public_reader: bool = False) -> int:
    return sum(
        item["status"] == "not_run"
        for item in result_gates(passed, public_reader=public_reader)
    )


def persist_redacted_serial(source: Path, destination: Path,
                            sensitive_values: Iterable[str]) -> None:
    """Copy the private boot log only after removing all invite/session values."""
    require(not destination.exists() and not destination.is_symlink(),
            "serial evidence path must be new")
    try:
        contents = source.read_bytes()
    except OSError as error:
        raise HarnessError("could not read private serial evidence") from error
    redactions = {value.encode("ascii") for value in sensitive_values if value}
    for value in redactions:
        contents = contents.replace(value, b"[REDACTED]")
    require(all(value not in contents for value in redactions),
            "private serial evidence could not be sanitized")
    try:
        fd = os.open(destination, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "wb") as output:
            output.write(contents)
            output.flush()
            os.fsync(output.fileno())
    except OSError as error:
        raise HarnessError("could not save sanitized serial evidence") from error


def launch_guest(command: list[str], uhyve: Path, serial: Path,
                 *, temp_root: Path, append_serial: bool = False) -> subprocess.Popen[bytes]:
    flags = os.O_WRONLY | (os.O_APPEND if append_serial else os.O_CREAT | os.O_EXCL)
    try:
        serial_fd = os.open(serial, flags, 0o600)
        with os.fdopen(serial_fd, "wb", buffering=0) as output:
            return subprocess.Popen(
                command,
                env=clean_env({"UHYVE_BIN": str(uhyve), "TMPDIR": str(temp_root)}),
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
    except OSError as error:
        raise HarnessError("could not launch the disposable Hermit guest") from error


def validate_android_probe_args(args: argparse.Namespace) -> None:
    if args.android_public_https_probe:
        require(args.android_peer_ip is not None
                and args.android_cert is not None and args.android_key is not None,
                "--android-public-https-probe requires --android-peer-ip, --android-cert, and --android-key")
        require(args.android_probe_seconds is not None,
                "--android-public-https-probe requires an explicit --android-probe-seconds value")
        validate_android_probe_duration(args.android_probe_seconds)
        return
    if args.android_public_http_probe:
        require(args.android_peer_ip is None and args.android_cert is None and args.android_key is None,
                "Android public HTTP probe does not use peer or TLS certificate options")
        require(args.android_probe_seconds is not None,
                "--android-public-http-probe requires an explicit --android-probe-seconds value")
        validate_android_probe_duration(args.android_probe_seconds)
        return
    if not args.android_print_probe:
        require(args.android_peer_ip is None and args.android_cert is None and args.android_key is None,
                "Android probe peer/certificate options require --android-print-probe")
        return
    require(not args.browser_secure_cookie,
            "--android-print-probe cannot be combined with --browser-secure-cookie")
    require(args.android_peer_ip is not None and args.android_cert is not None and args.android_key is not None,
            "--android-print-probe requires --android-peer-ip, --android-cert, and --android-key")
    if args.android_probe_seconds is None:
        args.android_probe_seconds = 180
    validate_android_probe_duration(args.android_probe_seconds)


def validate_mode_options(args: argparse.Namespace) -> None:
    require(not (args.public_reader and args.browser_secure_cookie),
            "--public-reader cannot be combined with the invitation-backed --browser-secure-cookie probe")
    require(not (args.public_reader and args.android_print_probe),
            "--public-reader cannot be combined with the invitation-backed --android-print-probe")
    if args.android_public_http_probe:
        require(args.public_reader,
                "--android-public-http-probe requires --public-reader")
        require(not args.android_print_probe,
                "--android-public-http-probe cannot be combined with --android-print-probe")
        require(not args.browser_secure_cookie,
                "--android-public-http-probe cannot be combined with --browser-secure-cookie")
        require(not args.android_public_https_probe,
                "Android public HTTP and HTTPS probes cannot be combined")
    if args.android_public_https_probe:
        require(args.public_reader,
                "--android-public-https-probe requires --public-reader")
        require(not args.android_print_probe,
                "--android-public-https-probe cannot be combined with --android-print-probe")
        require(not args.browser_secure_cookie,
                "--android-public-https-probe cannot be combined with --browser-secure-cookie")


def android_probe_host_config(args: argparse.Namespace) -> tuple[str, str, Path, Path]:
    tailscale = shutil.which("tailscale")
    ip = shutil.which("ip")
    require(tailscale is not None and ip is not None,
            "Android probe requires installed Tailscale and iproute2")
    status = run_private([tailscale, "status", "--json"], "inspect Tailscale peer state", timeout=10)
    bind_ip, host_name = tailnet_probe_identity(status, str(args.android_peer_ip))
    interface = run_private([ip, "-o", "-4", "addr", "show", "dev", "tailscale0"],
                            "inspect tailscale0 address", timeout=10)
    require_tailscale_interface_address(bind_ip, interface)
    certificate, key = validate_tailnet_tls_pair(args.android_cert, args.android_key, host_name)
    return bind_ip, host_name, certificate, key


def write_private_android_invite(source: Path, destination: Path) -> None:
    invitation = read_private_browser_invite(source)
    require(destination.parent.is_dir() and not destination.parent.is_symlink(),
            "Android invitation directory must be private and existing")
    require(stat.S_IMODE(destination.parent.stat().st_mode) == 0o700,
            "Android invitation directory must have mode 0700")
    fd = os.open(destination, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="ascii") as output:
        output.write(invitation + "\n")
        output.flush()
        os.fsync(output.fileno())


def mark_android_probe_ready(path: Path) -> None:
    require(not path.exists() and not path.is_symlink(), "Android probe ready marker already exists")
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="ascii") as output:
        output.write("ready\n")
        output.flush()
        os.fsync(output.fileno())


def wait_for_android_probe_ready(process: subprocess.Popen[bytes], ready_path: Path,
                                 timeout: int) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if ready_path.is_file() and not ready_path.is_symlink():
            require(stat.S_IMODE(ready_path.stat().st_mode) == 0o600,
                    "Android probe ready marker is not private")
            require(ready_path.read_text(encoding="ascii") == "ready\n",
                    "Android probe ready marker is invalid")
            return
        if process.poll() is not None:
            raise HarnessError("isolated Android probe exited before its private route was ready")
        time.sleep(0.1)
    raise HarnessError("isolated Android probe route did not become ready before timeout")


def run_android_probe_parent(args: argparse.Namespace, unshare: str) -> int:
    bind_ip, host_name, certificate, key = android_probe_host_config(args)
    temp_root = private_temp_root(args.temp_root)
    with tempfile.TemporaryDirectory(prefix="reader-hermit-android-probe-", dir=temp_root) as temporary:
        probe_dir = Path(temporary)
        os.chmod(probe_dir, 0o700)
        uds_path = probe_dir / "guest.sock"
        invite_path = probe_dir / "browser-invite.code"
        ready_path = probe_dir / "ready"
        child_env = clean_env({
            "READER_HERMIT_E2E_NETNS": "1",
            ANDROID_PROBE_UDS_ENV: str(uds_path),
            ANDROID_PROBE_INVITE_ENV: str(invite_path),
            ANDROID_PROBE_READY_ENV: str(ready_path),
        })
        command = [unshare, "--net", "--", sys.executable, str(Path(__file__).resolve()), *sys.argv[1:]]
        proxy = LoopbackTlsProbeProxy(
            certificate, key, None, bind_host=bind_ip,
            expected_peer_ip=str(args.android_peer_ip), upstream_unix_path=uds_path)
        process: subprocess.Popen[bytes] | None = None
        with proxy:
            try:
                process = subprocess.Popen(command, env=child_env, stdin=subprocess.DEVNULL,
                                           start_new_session=True)
            except OSError as error:
                raise HarnessError("could not start the isolated Android probe") from error
            try:
                wait_for_android_probe_ready(process, ready_path, args.timeout)
                require(invite_path.is_file() and not invite_path.is_symlink(),
                        "private Android invitation was not created")
                require(stat.S_IMODE(invite_path.stat().st_mode) == 0o600,
                        "private Android invitation has unsafe permissions")
                print(f"Android print probe URL: https://{host_name}:{proxy.port}/reader/")
                print(f"Private one-time invitation file: {invite_path}")
                return process.wait()
            finally:
                if process is not None and process.poll() is None:
                    # The child may need to stop a separately-sessioned Uhyve
                    # process in its finally block before this namespace can
                    # disappear. Give that bounded cleanup time before TERM,
                    # then allow the child's SIGTERM handler one more window.
                    stop_process_group(
                        process,
                        interrupt_timeout=ANDROID_PROBE_CHILD_GRACE_SECONDS,
                        terminate_timeout=ANDROID_PROBE_CHILD_GRACE_SECONDS,
                    )


def run_android_public_http_probe_parent(args: argparse.Namespace, unshare: str) -> int:
    temp_root = private_temp_root(args.temp_root)
    with tempfile.TemporaryDirectory(
        prefix="reader-hermit-android-public-http-probe-", dir=temp_root
    ) as temporary:
        probe_dir = Path(temporary)
        os.chmod(probe_dir, 0o700)
        uds_path = probe_dir / "guest.sock"
        ready_path = probe_dir / "ready"
        child_env = clean_env({
            "READER_HERMIT_E2E_NETNS": "1",
            ANDROID_PUBLIC_HTTP_UDS_ENV: str(uds_path),
            ANDROID_PUBLIC_HTTP_READY_ENV: str(ready_path),
        })
        command = [unshare, "--net", "--", sys.executable,
                   str(Path(__file__).resolve()), *sys.argv[1:]]
        proxy = LoopbackHttpProbeProxy(uds_path)
        process: subprocess.Popen[bytes] | None = None
        with proxy:
            try:
                process = subprocess.Popen(
                    command, env=child_env, stdin=subprocess.DEVNULL, start_new_session=True
                )
            except OSError as error:
                raise HarnessError("could not start the isolated Android public HTTP probe") from error
            try:
                wait_for_android_probe_ready(process, ready_path, args.timeout)
                print(
                    "Android public HTTP probe URL: "
                    f"http://{ANDROID_PUBLIC_HTTP_BIND_HOST}:{proxy.port}/reader/"
                )
                print(f"Loopback-only Debian listener port: {proxy.port}")
                print(f"Guest hold window: {args.android_probe_seconds} seconds")
                return process.wait()
            finally:
                if process is not None and process.poll() is None:
                    stop_process_group(
                        process,
                        interrupt_timeout=ANDROID_PROBE_CHILD_GRACE_SECONDS,
                        terminate_timeout=ANDROID_PROBE_CHILD_GRACE_SECONDS,
                    )


def run_android_public_https_probe_parent(args: argparse.Namespace, unshare: str) -> int:
    bind_ip, host_name, certificate, key = android_probe_host_config(args)
    temp_root = private_temp_root(args.temp_root)
    with tempfile.TemporaryDirectory(
        prefix="reader-hermit-android-public-https-probe-", dir=temp_root
    ) as temporary:
        probe_dir = Path(temporary)
        os.chmod(probe_dir, 0o700)
        uds_path = probe_dir / "guest.sock"
        ready_path = probe_dir / "ready"
        child_env = clean_env({
            "READER_HERMIT_E2E_NETNS": "1",
            ANDROID_PUBLIC_HTTPS_UDS_ENV: str(uds_path),
            ANDROID_PUBLIC_HTTPS_READY_ENV: str(ready_path),
        })
        command = [unshare, "--net", "--", sys.executable,
                   str(Path(__file__).resolve()), *sys.argv[1:]]
        proxy = LoopbackTlsProbeProxy(
            certificate, key, None, bind_host=bind_ip,
            expected_peer_ip=str(args.android_peer_ip), upstream_unix_path=uds_path,
            anonymous_public_reader=True, external_host_name=host_name,
        )
        process: subprocess.Popen[bytes] | None = None
        with proxy:
            try:
                process = subprocess.Popen(
                    command, env=child_env, stdin=subprocess.DEVNULL, start_new_session=True
                )
            except OSError as error:
                raise HarnessError("could not start the isolated Android public HTTPS probe") from error
            try:
                wait_for_android_probe_ready(process, ready_path, args.timeout)
                print(f"Android public HTTPS probe URL: https://{host_name}:{proxy.port}/reader/")
                print(f"Tailnet-only listener: {bind_ip}:{proxy.port}")
                print(f"Allowed Android peer: {args.android_peer_ip}")
                print(f"Guest hold window: {args.android_probe_seconds} seconds")
                return process.wait()
            finally:
                if process is not None and process.poll() is None:
                    stop_process_group(
                        process,
                        interrupt_timeout=ANDROID_PROBE_CHILD_GRACE_SECONDS,
                        terminate_timeout=ANDROID_PROBE_CHILD_GRACE_SECONDS,
                    )


def run_boot(args: argparse.Namespace) -> int:
    validate_ack(args.ack_lab)
    require(os.geteuid() == 0, "isolated Uhyve acceptance requires root for a private network namespace")
    require(Path("/dev/kvm").exists() and os.access("/dev/kvm", os.R_OK | os.W_OK),
            "read-write /dev/kvm access is required")
    chrome = resolve_chrome(args.chrome_bin) if args.browser_secure_cookie else None
    openssl = resolve_openssl() if args.browser_secure_cookie else None
    browser_uid, browser_gid = (
        resolve_browser_identity(chrome)
        if chrome is not None else (None, None)
    )
    guest = regular_file(args.guest, "Hermit guest ELF", executable=True)
    runner = regular_file(args.runner, "Hermit Uhyve runner", executable=True)
    admin = regular_file(args.admin, "host headscale_mini admin binary", executable=True)
    mint = regular_file(args.mint, "host Reader mint binary", executable=True)
    uhyve = regular_file(args.uhyve, "Uhyve executable", executable=True)
    snapshot, shard_count = validate_snapshot(args.snapshot, args.manifest_sha256)
    cookie_name = args.session_cookie_name or DEFAULT_SESSION_COOKIE_NAME

    if os.environ.get("READER_HERMIT_E2E_NETNS") != "1":
        unshare = shutil.which("unshare")
        require(unshare is not None, "util-linux unshare is required for isolation")
        if args.android_public_http_probe:
            return run_android_public_http_probe_parent(args, unshare)
        if args.android_public_https_probe:
            return run_android_public_https_probe_parent(args, unshare)
        if args.android_print_probe:
            return run_android_probe_parent(args, unshare)
        child_values = {"READER_HERMIT_E2E_NETNS": "1"}
        if browser_uid is not None and browser_gid is not None:
            child_values.update({
                "READER_HERMIT_BROWSER_UID": str(browser_uid),
                "READER_HERMIT_BROWSER_GID": str(browser_gid),
            })
        child_env = clean_env(child_values)
        command = [unshare, "--net", "--", sys.executable, str(Path(__file__).resolve()), *sys.argv[1:]]
        try:
            return subprocess.run(command, env=child_env, stdin=subprocess.DEVNULL, check=False).returncode
        except OSError as error:
            raise HarnessError("could not enter an isolated network namespace") from error

    result_dir = private_new_directory(args.result_dir)
    tap = "rhe2e" + os.urandom(3).hex()
    require(len(tap) <= 15, "generated TAP name is too long")
    configure_private_network(tap)

    temp_root = private_temp_root(args.temp_root)
    with tempfile.TemporaryDirectory(prefix="reader-hermit-e2e-", dir=temp_root) as temp:
        work = Path(temp)
        os.chmod(work, 0o700)
        state, browser_invite = create_fresh_state(
            work, admin, mint, create_browser_invite=not args.public_reader)
        sensitive_values = (
            [read_private_browser_invite(browser_invite)]
            if browser_invite is not None else []
        )
        android_uds = os.environ.get(ANDROID_PROBE_UDS_ENV) if args.android_print_probe else None
        android_invite = os.environ.get(ANDROID_PROBE_INVITE_ENV) if args.android_print_probe else None
        android_ready = os.environ.get(ANDROID_PROBE_READY_ENV) if args.android_print_probe else None
        if args.android_print_probe:
            require(android_uds is not None and android_invite is not None and android_ready is not None,
                    "Android probe requires its host-side private relay")
            require(browser_invite is not None,
                    "Android probe requires its disposable browser invitation")
            write_private_android_invite(browser_invite, Path(android_invite))
        android_public_http_uds = (
            os.environ.get(ANDROID_PUBLIC_HTTP_UDS_ENV)
            if args.android_public_http_probe else None
        )
        android_public_http_ready = (
            os.environ.get(ANDROID_PUBLIC_HTTP_READY_ENV)
            if args.android_public_http_probe else None
        )
        if args.android_public_http_probe:
            require(android_public_http_uds is not None and android_public_http_ready is not None,
                    "Android public HTTP probe requires its private loopback relay")
            require(args.public_reader,
                    "Android public HTTP probe requires public Reader mode")
        android_public_https_uds = (
            os.environ.get(ANDROID_PUBLIC_HTTPS_UDS_ENV)
            if args.android_public_https_probe else None
        )
        android_public_https_ready = (
            os.environ.get(ANDROID_PUBLIC_HTTPS_READY_ENV)
            if args.android_public_https_probe else None
        )
        if args.android_public_https_probe:
            require(android_public_https_uds is not None and android_public_https_ready is not None,
                    "Android public HTTPS probe requires its private relay")
            require(args.public_reader,
                    "Android public HTTPS probe requires public Reader mode")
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
        # Keep the raw guest console inside the private temporary directory.
        # It is copied into evidence only after invite/session values are redacted.
        serial = work / "serial.log"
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
        command.extend(guest_cookie_arguments(cookie_name, public_reader=args.public_reader))
        process: subprocess.Popen[bytes] | None = None
        passed_gates: set[str] = set()
        http_checks: list[str] = []
        try:
            process = launch_guest(command, uhyve, serial, temp_root=work)
            wait_for_boot(process, serial, args.timeout)
            http_checks = verify_http_routes(public_reader=args.public_reader)
            if args.android_print_probe:
                with UnixSocketGuestRelay(Path(android_uds)):
                    mark_android_probe_ready(Path(android_ready))
                    time.sleep(args.android_probe_seconds)
                    require(process.poll() is None,
                            "Hermit guest stopped during the Android print-probe window")
                passed_gates.update(VERIFIED_ANDROID_PROBE_GATES)
                http_checks.extend((
                    "tailnet HTTPS listener was relayed through a private Unix socket",
                    "fresh invitation was stored in private temporary state for optional manual use",
                    "the harness did not automatically open or save an Android print preview",
                ))
            elif args.android_public_http_probe:
                http_checks.extend(verify_public_reader_access())
                with UnixSocketGuestRelay(Path(android_public_http_uds)):
                    mark_android_probe_ready(Path(android_public_http_ready))
                    time.sleep(args.android_probe_seconds)
                    require(process.poll() is None,
                            "Hermit guest stopped during the Android public HTTP probe window")
                passed_gates.update(VERIFIED_PUBLIC_HTTP_GATES)
                passed_gates.update(VERIFIED_ANDROID_PUBLIC_HTTP_PROBE_GATES)
                http_checks.extend((
                    "public Reader reads passed without a browser invitation or cookie",
                    "loopback-only HTTP bridge was relayed through a private Unix socket",
                    "the bridge rejected request cookies and upstream Set-Cookie headers",
                    "the harness did not invoke ADB or automatically open the Android browser",
                ))
            elif args.android_public_https_probe:
                require(android_public_https_uds is not None and android_public_https_ready is not None,
                        "Android public HTTPS probe relay was not initialized")
                http_checks.extend(verify_public_reader_access())
                with UnixSocketGuestRelay(Path(android_public_https_uds)):
                    mark_android_probe_ready(Path(android_public_https_ready))
                    time.sleep(args.android_probe_seconds)
                    require(process.poll() is None,
                            "Hermit guest stopped during the Android public HTTPS probe window")
                passed_gates.update(VERIFIED_PUBLIC_HTTP_GATES)
                passed_gates.update(VERIFIED_ANDROID_PUBLIC_HTTPS_PROBE_GATES)
                http_checks.extend((
                    "public Reader reads passed without an invitation or browser cookie",
                    "HTTPS bridge bound to tailscale0 and filtered the exact Android Tailscale peer",
                    "bridge preserved the MagicDNS Host authority, stripped request cookies, and rejected Set-Cookie",
                    "the harness did not invoke ADB or automatically open the Android browser",
                ))
            else:
                if args.public_reader:
                    http_checks.extend(verify_public_reader_access())
                    passed_gates = set(VERIFIED_PUBLIC_HTTP_GATES)
                else:
                    require(browser_invite is not None,
                            "invite-mode harness did not create a browser invitation")
                    browser_checks, browser_session_material = verify_authenticated_browser_routes(
                        browser_invite, sensitive_values, cookie_name=cookie_name)
                    http_checks.extend(browser_checks)
                    passed_gates = set(VERIFIED_HTTP_GATES)
                    if args.browser_secure_cookie:
                        require(chrome is not None and openssl is not None
                                and browser_uid is not None and browser_gid is not None,
                                "secure-cookie probe inputs were not initialized")
                        http_checks.extend(verify_secure_cookie_browser(
                            browser_session_material, work, chrome, openssl,
                            browser_uid, browser_gid, sensitive_values, cookie_name))
                        passed_gates.update(VERIFIED_BROWSER_GATES)
                time.sleep(args.stability_seconds)
                require(process.poll() is None,
                        "Hermit guest stopped after reporting readiness; see private serial.log")

                stop_process_group(process)
                process = None
                restart_log_offset = serial.stat().st_size
                process = launch_guest(command, uhyve, serial, temp_root=work, append_serial=True)
                wait_for_boot(process, serial, args.timeout, restart_log_offset)
                restart_checks = (
                    verify_restarted_public_reader()
                    if args.public_reader
                    else verify_restarted_browser_session(
                        browser_session_material.cookie, cookie_name=cookie_name)
                )
                http_checks.extend(restart_checks)
                time.sleep(args.stability_seconds)
                require(process.poll() is None,
                        "Hermit guest stopped after restart readiness; see private serial.log")
                passed_gates.update(VERIFIED_RESTART_GATES)
                if args.public_reader:
                    http_checks.extend(verify_public_reader_rate_limit())
                    passed_gates.update(VERIFIED_PUBLIC_RATE_LIMIT_GATES)
        finally:
            if process is not None:
                stop_process_group(process)
            persist_redacted_serial(serial, result_dir / "serial.log", sensitive_values)
        require(
            all(not path.exists() for path in uncommitted_files),
            "Hermit recovery left files absent from the last committed state slot",
        )
        http_checks.append("boot recovery removed uncommitted and filtered temporary state files")

    report = {
        "schema": (
            "reader-hermit-e2e-android-public-https-probe/v1" if args.android_public_https_probe
            else "reader-hermit-e2e-android-public-http-probe/v1" if args.android_public_http_probe
            else
            "reader-hermit-e2e-android-print-probe/v1" if args.android_print_probe
            else "reader-hermit-e2e-public-reader/v1" if args.public_reader
            else "reader-hermit-e2e-browser/v1" if args.browser_secure_cookie
            else "reader-hermit-e2e-http/v1"
        ),
        "result": (
            "android_public_https_probe_ready" if args.android_public_https_probe
            else "android_public_http_probe_ready" if args.android_public_http_probe
            else
            "android_print_probe_ready" if args.android_print_probe
            else "public_reader_smoke_pass" if args.public_reader
            else "http_and_browser_smoke_pass" if args.browser_secure_cookie
            else "http_smoke_pass"
        ),
        "runner_provenance": runner_provenance(args),
        "guest_elf_sha256": sha256(guest),
        "uhyve_sha256": sha256(uhyve),
        "snapshot_manifest_sha256": args.manifest_sha256,
        "snapshot_shards": shard_count,
        "session_cookie_name": cookie_name,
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
            *([] if args.android_print_probe or args.android_public_http_probe
              or args.android_public_https_probe else [
                "the same disposable state directory was used for both guest boots",
            ]),
            *(["public-reader mode created no browser invitation and sent no cookie"]
              if args.public_reader else []),
            "test enrollment invitation and role pairing validated before boot",
            "Hermit verified the pinned read-only catalog and opened its HTTP-only listener",
            "isolated network namespace had no default route before or after TAP setup",
            *http_checks,
            ("guest remained alive for the bounded Android public HTTPS probe window"
             if args.android_public_https_probe
             else "guest remained alive for the bounded Android public HTTP probe window"
             if args.android_public_http_probe
             else "guest remained alive for the bounded Android print-probe window"
             if args.android_print_probe
             else "guest remained running through the configured stability interval after each boot"),
            "only the supplied Hermit Uhyve runner was launched; no Asterinas or host renderer fallback was invoked",
        ],
        "gates": result_gates(passed_gates, public_reader=args.public_reader),
    }
    report_path = result_dir / "result.json"
    fd = os.open(report_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as output:
        json.dump(report, output, indent=2)
        output.write("\n")
        output.flush()
        os.fsync(output.fileno())
    print(f"Hermit boot smoke passed; private evidence: {result_path_label(report_path)}")
    print(f"Acceptance gates still unrun: {unrun_gate_count(passed_gates, public_reader=args.public_reader)}")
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
    command.add_argument("--session-cookie-name",
                         help="custom guest cookie name for same-host parallel canaries")
    command.add_argument("--public-reader", action="store_true",
                         help="opt in to anonymous allowlisted reads and same-origin print-gate checks")
    command.add_argument("--result-dir", type=Path, required=True,
                         help="new private directory for serial.log and result.json")
    command.add_argument("--temp-root", type=Path, default=Path("/tmp"),
                         help="existing directory for private disposable E2E state (default: /tmp)")
    command.add_argument("--ack-lab", required=True,
                         help=f"required explicit confirmation: {ACK}")
    command.add_argument("--timeout", type=int, default=120,
                         help="seconds to wait for Hermit startup markers")
    command.add_argument("--stability-seconds", type=int, default=10,
                         help="seconds the ready guest must remain alive")
    command.add_argument("--browser-secure-cookie", action="store_true",
                         help="opt in to the isolated HTTPS Chrome Secure/HttpOnly cookie probe")
    command.add_argument("--chrome-bin", type=Path,
                         help="installed Google Chrome executable (requires --browser-secure-cookie)")
    command.add_argument("--android-print-probe", action="store_true",
                         help="hold a fresh isolated guest for a bounded tailnet-only Android session")
    command.add_argument("--android-public-http-probe", action="store_true",
                         help="with --public-reader, hold a guest behind a loopback-only HTTP bridge")
    command.add_argument("--android-public-https-probe", action="store_true",
                         help="with --public-reader, hold a guest behind an exact-peer-filtered tailnet HTTPS bridge")
    command.add_argument("--android-peer-ip", help="exact online Android Tailscale IPv4 peer")
    command.add_argument("--android-cert", type=Path,
                         help="existing Tailscale HTTPS certificate for the local MagicDNS name")
    command.add_argument("--android-key", type=Path,
                         help="existing private Tailscale HTTPS key (mode 0600)")
    command.add_argument("--android-probe-seconds", type=int,
                         help="bounded Android probe window in seconds (30–600)")
    command.add_argument("--memory", default="512MiB")
    command.add_argument("--cpus", type=int, default=1)
    return command


def main() -> int:
    args = parser().parse_args()
    graceful_probe_child = (
        (args.android_print_probe or args.android_public_http_probe or args.android_public_https_probe)
        and os.environ.get("READER_HERMIT_E2E_NETNS") == "1"
    )
    previous_sigterm_handler = None
    if graceful_probe_child:
        previous_sigterm_handler = signal.signal(signal.SIGTERM, graceful_probe_shutdown)
    try:
        require(args.timeout > 0 and args.stability_seconds >= 0,
                "timeout must be positive and stability interval nonnegative")
        require(args.cpus > 0, "CPU count must be positive")
        require(args.session_cookie_name is None
                or valid_session_cookie_name(args.session_cookie_name),
                "session cookie name is not a valid HTTP cookie token")
        validate_android_probe_args(args)
        validate_mode_options(args)
        require(args.chrome_bin is None or args.browser_secure_cookie,
                "--chrome-bin requires --browser-secure-cookie")
        return run_boot(args)
    except GracefulProbeShutdown:
        return 128 + signal.SIGTERM
    except HarnessError as error:
        print(f"Hermit E2E refused/failed: {error}", file=sys.stderr)
        return 2
    finally:
        if graceful_probe_child and previous_sigterm_handler is not None:
            signal.signal(signal.SIGTERM, previous_sigterm_handler)


def graceful_probe_shutdown(signum: int, _frame: object) -> None:
    if signum == signal.SIGTERM:
        raise GracefulProbeShutdown()


if __name__ == "__main__":
    raise SystemExit(main())
