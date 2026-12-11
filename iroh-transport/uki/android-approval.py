#!/usr/bin/env python3
"""Approve Android endpoint keys after checking the signed APK on the Debian host."""

import argparse
import hmac
import json
from pathlib import Path
import re
import socket
import struct
import subprocess
import threading
import time

from app_proofs import AndroidVerifier, AttestationUnavailable
from refresh_revocations import update

APPROVED = b"\x01"
DENIED = b"\x02"
UNAVAILABLE = b"\x03"
MAX_REQUEST = 24 * 1024


def approve(request, token, verifier, server, allowlist):
    if not isinstance(request, dict) or set(request) != {"token", "device", "challenge", "chain"}:
        return DENIED
    provided = request["token"]
    if not isinstance(provided, str) or not provided.isascii() or not hmac.compare_digest(provided, token):
        return DENIED
    device, challenge, chain = (request[key] for key in ("device", "challenge", "chain"))
    if (
        not isinstance(device, str)
        or not re.fullmatch(r"private-reader:1:device:[a-f0-9]{64}:[a-f0-9]{64}", device)
        or not isinstance(challenge, str)
        or not re.fullmatch(r"[A-Za-z0-9_-]{43}", challenge)
        or not isinstance(chain, list)
        or not 2 <= len(chain) <= 8
        or any(not isinstance(cert, str) or not 128 <= len(cert) <= 8192 for cert in chain)
    ):
        return DENIED
    if verifier({"challenge": challenge, "chain": chain}) is None:
        return DENIED
    result = subprocess.run(
        [str(server), "allow-device", str(allowlist), "-"],
        input=device.encode("ascii"), capture_output=True, timeout=4, check=False,
    )
    if result.returncode != 0:
        return UNAVAILABLE
    return APPROVED


def handle(connection, token, verifier, server, allowlist):
    with connection, connection.makefile("rb") as body:
        connection.settimeout(5)
        try:
            length, = struct.unpack("!I", body.read(4))
            if length > MAX_REQUEST:
                return
            frame = body.read(length)
            if len(frame) != length:
                return
            result = approve(json.loads(frame), token, verifier, server, allowlist)
        except (ValueError, struct.error, RecursionError):
            result = DENIED
        except (OSError, AttestationUnavailable, subprocess.TimeoutExpired):
            result = UNAVAILABLE
        try:
            connection.sendall(result)
        except OSError:
            pass
        if result == APPROVED:
            print("Android APK verified and device approved", flush=True)
        elif result == UNAVAILABLE:
            print("Android verifier temporarily unavailable", flush=True)


def refresh(path):
    while True:
        try:
            update(path)
        except Exception:
            print("Android attestation revocation refresh failed", flush=True)
        time.sleep(3600)


def serve(port, token, verifier, server, allowlist):
    with socket.create_server(("127.0.0.1", port), backlog=6) as listener:
        print("Android verifier listening on the host loopback interface", flush=True)
        while True:
            connection, _ = listener.accept()
            handle(connection, token, verifier, server, allowlist)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("directory", type=Path)
    cli.add_argument("signer")
    cli.add_argument("minimum_version", type=int)
    options = cli.parse_args()
    root = options.directory
    key_dir = root / "keys"
    address, token = (key_dir / "enrollment-verifier").read_text().split()
    port = int(address.rsplit(":", 1)[1])
    if not re.fullmatch(r"[a-f0-9]{64}", token):
        raise ValueError("Invalid guest authorization token")
    revocations = root / "approval-state" / "revocations.json"
    verifier = AndroidVerifier(Path(__file__).parent, options.signer, options.minimum_version, revocations)
    threading.Thread(target=refresh, args=(revocations,), daemon=True).start()
    serve(port, token, verifier, root / "private-reader-iroh", key_dir / "allowed_clients")


if __name__ == "__main__":
    main()
