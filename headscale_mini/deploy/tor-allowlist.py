#!/usr/bin/env python3
"""Export a firewall allowlist from a trusted Tor client's verified cached consensus.

This parser checks freshness and addresses. It does not authenticate a consensus
download. Its input must come from a trusted Tor client that already checked it.
"""
import argparse
from datetime import datetime, timezone
from ipaddress import IPv4Address
from pathlib import Path

def endpoint(address, port):
    ip = IPv4Address(address)
    port = int(port)
    if not ip.is_global or ip.is_multicast or not 1 <= port <= 65535:
        raise ValueError("invalid relay endpoint")
    return f"{ip} {port}"


def routes(consensus, fallback, now):
    rows = set()
    for line in fallback:
        rows.add(endpoint(*line.split()))
    valid_from = valid_to = pending = None
    count = 0
    for line in consensus:
        if line.startswith(("valid-after ", "valid-until ")):
            at = datetime.strptime(line.strip().split(" ", 1)[1], "%Y-%m-%d %H:%M:%S")
            if line.startswith("valid-after "):
                valid_from = at.replace(tzinfo=timezone.utc)
            else:
                valid_to = at.replace(tzinfo=timezone.utc)
        elif line.startswith("r "):
            # Full and microdescriptor consensuses end the r line with IP ORPort DirPort.
            pending = line.split()[-3:-1]
        elif line.startswith("s ") and pending:
            if {"Running", "Valid"} <= set(line.split()):
                rows.add(endpoint(*pending))
                count += 1
            pending = None
    if not (count and valid_from and valid_to and valid_from <= now < valid_to):
        raise ValueError("empty, expired or future consensus")
    if len(rows) > 16384:
        raise ValueError("relay set exceeds firewall capacity")
    return sorted(rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("verified_consensus", type=Path)
    parser.add_argument("fallback", type=Path)
    args = parser.parse_args()
    with args.verified_consensus.open() as consensus, args.fallback.open() as fallback:
        print("\n".join(routes(consensus, fallback, datetime.now(timezone.utc))))
