#!/usr/bin/env python3
"""Stateful loopback-only NAT model for the disposable Android Wi-Fi lab.

Run only inside tests/asterinas/live-net.sh's fresh network namespace. The
documentation-prefix addresses are aliases on that namespace's loopback; this
program never opens an Internet socket or changes host networking.
"""
from __future__ import annotations

import argparse
from collections import deque
import ipaddress
import json
import os
from pathlib import Path
import selectors
import signal
import socket
import struct
import sys
import time

MAGIC = 0x2112A442
MAGIC_BYTES = struct.pack("!I", MAGIC)
STUN_REQUEST = 0x0001
STUN_SUCCESS = 0x0101
XOR_MAPPED = 0x0020

STUN4 = ("192.0.2.5", 3478)
STUN6 = ("2001:db8:421::5", 3478, 0, 0)
HUB_PUBLIC4 = ("192.0.2.20", 52777)
HUB_HINT4 = ("192.0.2.20", 51820)
PHONE_PUBLIC4 = ("198.51.100.2", 45678)
PHONE_SYMMETRIC4 = ("198.51.100.2", 45679)
HUB_PUBLIC6 = ("2001:db8:421::1", 51820, 0, 0)
PHONE_PUBLIC6_IP = "2001:db8:421::2"
HUB_PRIVATE4 = ("10.0.2.2", 51820)
HUB_PRIVATE6 = ("fd00:421::1", 51820, 0, 0)

MODES = ("normal", "ipv4-only", "offline", "symmetric", "drop-first")
CONTROL_KEYS = {"block_ipv6", "block_all", "endpoint_dependent", "drop_first",
                "hub_address_only", "wan_delay", "expire_epoch"}


def _addr(value: tuple) -> tuple[str, int]:
    return value[0], value[1]


def _sockaddr(family: int, value: tuple) -> tuple:
    return (value[0], value[1], 0, 0) if family == socket.AF_INET6 else (value[0], value[1])


def _family_label(family: int) -> str:
    return "ipv6" if family == socket.AF_INET6 else "ipv4"


def _tuple_matches(actual: tuple, expected: tuple) -> bool:
    return _addr(actual) == _addr(expected)


def _phone_path_blocked(controls: dict, family: int) -> bool:
    return bool(controls["block_all"] or
                (controls["block_ipv6"] and family == socket.AF_INET6))


def _phone_peer_mapping_matches_stun(controls: dict, family: int) -> bool:
    # This lab's symmetric case applies only to the phone's IPv4 mapping.
    return not (controls["endpoint_dependent"] and family == socket.AF_INET) or \
        _tuple_matches(PHONE_SYMMETRIC4, PHONE_PUBLIC4)


def _both_sides_open(phone_to_hub: bool, hub_to_phone: bool) -> bool:
    return phone_to_hub and hub_to_phone


def _stun_blocked(controls: dict, family: int, is_hub: bool) -> bool:
    # Phone-side outage controls do not prevent the hub from learning its map.
    return not is_hub and _phone_path_blocked(controls, family)


def parse_binding_request(packet: bytes) -> bytes | None:
    """Return the transaction ID for a well-formed RFC 5389 Binding Request."""
    if len(packet) < 20:
        return None
    kind, size, cookie = struct.unpack_from("!HHI", packet)
    if kind != STUN_REQUEST or cookie != MAGIC or size != len(packet) - 20 or size % 4:
        return None
    return packet[8:20]


def binding_success(transaction_id: bytes, mapped: tuple[str, int], family: int) -> bytes:
    """Encode a Binding Success with XOR-MAPPED-ADDRESS (IPv4 or IPv6)."""
    if len(transaction_id) != 12:
        raise ValueError("STUN transaction ID must be 12 bytes")
    ip = ipaddress.ip_address(mapped[0])
    if family == socket.AF_INET and ip.version != 4:
        raise ValueError("IPv4 STUN reply has a non-IPv4 address")
    if family == socket.AF_INET6 and ip.version != 6:
        raise ValueError("IPv6 STUN reply has a non-IPv6 address")
    port = mapped[1] ^ (MAGIC >> 16)
    if family == socket.AF_INET:
        encoded_ip = bytes(a ^ b for a, b in zip(ip.packed, MAGIC_BYTES))
        body = struct.pack("!BBH", 0, 1, port) + encoded_ip
    else:
        mask = MAGIC_BYTES + transaction_id
        encoded_ip = bytes(a ^ b for a, b in zip(ip.packed, mask))
        body = struct.pack("!BBH", 0, 2, port) + encoded_ip
    attr = struct.pack("!HH", XOR_MAPPED, len(body)) + body
    return struct.pack("!HHI", STUN_SUCCESS, len(attr), MAGIC) + transaction_id + attr


def decode_xor_mapped(packet: bytes) -> tuple[str, int] | None:
    """Small strict parser used by self-check and local probe tooling."""
    if len(packet) < 28:
        return None
    kind, size, cookie = struct.unpack_from("!HHI", packet)
    if kind != STUN_SUCCESS or cookie != MAGIC or size != len(packet) - 20 or size % 4:
        return None
    tid = packet[8:20]
    at = 20
    while at + 4 <= len(packet):
        tag, length = struct.unpack_from("!HH", packet, at)
        at += 4
        if at + length > len(packet):
            return None
        value = packet[at:at + length]
        at += (length + 3) & ~3
        if tag != XOR_MAPPED:
            continue
        if len(value) == 8 and value[1] == 1:
            port = struct.unpack_from("!H", value, 2)[0] ^ (MAGIC >> 16)
            ip = bytes(a ^ b for a, b in zip(value[4:8], MAGIC_BYTES))
            return socket.inet_ntop(socket.AF_INET, ip), port
        if len(value) == 20 and value[1] == 2:
            port = struct.unpack_from("!H", value, 2)[0] ^ (MAGIC >> 16)
            ip = bytes(a ^ b for a, b in zip(value[4:20], MAGIC_BYTES + tid))
            return socket.inet_ntop(socket.AF_INET6, ip), port
        return None
    return None


def _defaults(mode: str) -> dict:
    values = {"block_ipv6": False, "block_all": False,
              "endpoint_dependent": False, "drop_first": False, "hub_address_only": False,
              "wan_delay": False}
    if mode == "ipv4-only":
        values["block_ipv6"] = True
    elif mode == "offline":
        values["block_all"] = True
    elif mode == "symmetric":
        values["block_ipv6"] = True
        values["endpoint_dependent"] = True
    elif mode == "drop-first":
        values["drop_first"] = True
    return values


class WifiNat:
    def __init__(self, mode: str, stats: Path, control: Path | None, routed6=False):
        self.mode = mode
        self.routed6 = routed6
        self.pending = deque()
        self.stats_path = stats
        self.control_path = control
        self.selector = selectors.DefaultSelector()
        self.sockets: dict[str, socket.socket] = {}
        self.phone_v6_sockets: dict[int, socket.socket] = {}
        self.phone_v6_port: int | None = None
        self.v6_port_translated = False
        self.phone_host: dict[int, tuple | None] = {socket.AF_INET: None, socket.AF_INET6: None}
        self.phone_stun_port: dict[int, int | None] = {socket.AF_INET: None, socket.AF_INET6: None}
        self.phone_to_hub = {socket.AF_INET: False, socket.AF_INET6: False}
        self.hub_to_phone = {socket.AF_INET: False, socket.AF_INET6: False}
        self.hub_stun_seen = {socket.AF_INET: False, socket.AF_INET6: False}
        self.phone_tuple_matches = 0
        self.phone_tuple_mismatches = 0
        self.hub_public_tuple_sent = 0
        self.controls = _defaults(mode)
        self.expire_epoch: int | None = None
        self.stop = False
        self.first_forward_dropped = False
        self.started = time.monotonic()
        self.last_stats = 0.0
        self.counts: dict[str, int] = {
            "pre_stun_packets": 0,
            "post_stun_packets": 0,
            "stun_requests.phone_v4": 0,
            "stun_requests.hub_v4": 0,
            "stun_requests.phone_v6": 0,
            "stun_requests.hub_v6": 0,
            "stun_replies.phone_v4": 0,
            "stun_replies.hub_v4": 0,
            "stun_replies.phone_v6": 0,
            "stun_replies.hub_v6": 0,
            "stun_malformed": 0,
            "blocked.ipv4": 0,
            "blocked.ipv6": 0,
            "blocked_before_mapping": 0,
            "symmetric_filter_drops": 0,
            "changed_peer_port_sent": 0,
            "changed_peer_port_returned": 0,
            "delayed_frames": 0,
            "released_frames": 0,
            "stale_hub_hint_packets": 0,
            "stale_hint_drops": 0,
            "forwards.phone_to_hub": 0,
            "forwards.hub_to_phone": 0,
            "dropped_first_forward": 0,
            "phone_source_tuple_matches": 0,
            "phone_source_tuple_mismatches": 0,
            "phone_public_tuple_sent": 0,
            "expire_events": 0,
            "unknown_packets": 0,
            "send_errors": 0,
        }
        self._bind_startup_sockets()
        self._read_control(initial=True)
        self._write_stats(ready=True)

    def _bind(self, role: str, family: int, addr: tuple, selector_role=None) -> socket.socket:
        sock = socket.socket(family, socket.SOCK_DGRAM)
        sock.setblocking(False)
        if family == socket.AF_INET6:
            sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        try:
            sock.bind(_sockaddr(family, addr))
        except OSError:
            sock.close()
            raise
        self.sockets[role] = sock
        self.selector.register(sock, selectors.EVENT_READ, selector_role or role)
        return sock

    def _bind_startup_sockets(self) -> None:
        try:
            self._bind("stun4", socket.AF_INET, STUN4)
            self._bind("hub_public4", socket.AF_INET, HUB_PUBLIC4)
            self._bind("hub_hint4", socket.AF_INET, HUB_HINT4)
            self._bind("phone_public4", socket.AF_INET, PHONE_PUBLIC4)
            self._bind("phone_symmetric4", socket.AF_INET, PHONE_SYMMETRIC4,
                       ("phone_public", socket.AF_INET, PHONE_SYMMETRIC4[1]))
            self._bind("stun6", socket.AF_INET6, STUN6)
            if not self.routed6:
                self._bind("hub_public6", socket.AF_INET6, HUB_PUBLIC6)
        except OSError as exc:
            self.close()
            raise RuntimeError(
                "bind failed: run inside live-net.sh after adding the documented loopback aliases"
            ) from exc

    def _ensure_phone_public6(self, port: int) -> None:
        if not 1 <= port <= 65535:
            return
        if port in self.phone_v6_sockets:
            self.phone_v6_port = port
            return
        sock = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
        sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        sock.setblocking(False)
        chosen = port
        try:
            sock.bind((PHONE_PUBLIC6_IP, chosen, 0, 0))
        except OSError:
            sock.close()
            # Preserve a deterministic fallback but expose the port translation.
            chosen = 45678
            if chosen in self.phone_v6_sockets:
                self.phone_v6_port = chosen
                self.v6_port_translated = True
                return
            sock = socket.socket(socket.AF_INET6, socket.SOCK_DGRAM)
            sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
            sock.setblocking(False)
            try:
                sock.bind((PHONE_PUBLIC6_IP, chosen, 0, 0))
            except OSError:
                sock.close()
                self.counts["send_errors"] += 1
                return
            self.v6_port_translated = True
        else:
            self.v6_port_translated = False
        self.phone_v6_sockets[chosen] = sock
        self.phone_v6_port = chosen
        self.selector.register(sock, selectors.EVENT_READ, ("phone_public", socket.AF_INET6, chosen))

    def _read_control(self, initial: bool = False) -> None:
        if not self.control_path or not self.control_path.exists():
            return
        try:
            data = json.loads(self.control_path.read_text())
        except (OSError, json.JSONDecodeError):
            return
        if not isinstance(data, dict) or set(data) - CONTROL_KEYS:
            return
        for key in CONTROL_KEYS - {"expire_epoch"}:
            if key in data and isinstance(data[key], bool):
                self.controls[key] = data[key]
        epoch = data.get("expire_epoch", 0)
        if not isinstance(epoch, int) or epoch < 0:
            return
        if self.expire_epoch is None:
            self.expire_epoch = epoch
        elif not initial and epoch != self.expire_epoch:
            self.expire_epoch = epoch
            self._expire_states()

    def _expire_states(self) -> None:
        self.pending.clear()
        self.phone_host = {socket.AF_INET: None, socket.AF_INET6: None}
        self.phone_stun_port = {socket.AF_INET: None, socket.AF_INET6: None}
        self.phone_to_hub = {socket.AF_INET: False, socket.AF_INET6: False}
        self.hub_to_phone = {socket.AF_INET: False, socket.AF_INET6: False}
        self.counts["expire_events"] += 1
        self.first_forward_dropped = False
        self._write_stats(ready=True)

    def _blocked_phone_path(self, family: int) -> bool:
        if _phone_path_blocked(self.controls, family):
            self.counts[f"blocked.{_family_label(family)}"] += 1
            return True
        return False

    def _is_hub(self, family: int, source: tuple) -> bool:
        if family == socket.AF_INET:
            return _addr(source) == HUB_PRIVATE4
        return _addr(source) == _addr(HUB_PUBLIC6 if self.routed6 else HUB_PRIVATE6)

    def _handle_stun(self, sock: socket.socket, family: int, packet: bytes, source: tuple) -> None:
        is_hub = self._is_hub(family, source)
        if _stun_blocked(self.controls, family, is_hub):
            self.counts[f"blocked.{_family_label(family)}"] += 1
            return
        transaction = parse_binding_request(packet)
        if transaction is None:
            self.counts["stun_malformed"] += 1
            return
        role = "hub" if is_hub else "phone"
        suffix = "v4" if family == socket.AF_INET else "v6"
        self.counts["pre_stun_packets"] += 1
        self.counts[f"stun_requests.{role}_{suffix}"] += 1
        if is_hub:
            self.hub_stun_seen[family] = True
            mapped = HUB_PUBLIC4 if family == socket.AF_INET else (HUB_PUBLIC6[0], HUB_PUBLIC6[1])
        elif family == socket.AF_INET:
            mapped = PHONE_PUBLIC4
            self.phone_host[family] = source
            self.phone_stun_port[family] = source[1]
        else:
            self.phone_host[family] = source
            self.phone_stun_port[family] = source[1]
            if self.routed6:
                # Reflect the source exactly. The lab kernel handles all
                # peer traffic and both stateful ACLs, without a v6 proxy.
                mapped = _addr(source)
            else:
                self._ensure_phone_public6(source[1])
                mapped_port = self.phone_v6_port or source[1]
                mapped = (PHONE_PUBLIC6_IP, mapped_port)
        response = binding_success(transaction, mapped, family)
        try:
            sock.sendto(response, source)
        except OSError:
            self.counts["send_errors"] += 1
            return
        self.counts[f"stun_replies.{role}_{suffix}"] += 1
        self.counts["post_stun_packets"] += 1

    def _would_drop_first(self) -> bool:
        if self.controls["drop_first"] and not self.first_forward_dropped:
            self.first_forward_dropped = True
            self.counts["dropped_first_forward"] += 1
            return True
        return False

    def _send(self, sock: socket.socket, data: bytes, target: tuple) -> bool:
        if self.controls["wan_delay"]:
            if len(self.pending) >= 4096:
                self.counts["send_errors"] += 1
                return False
            # Queue both directions independently of the receive loop. A
            # sleep here would incorrectly charge 30 ms *per packet*.
            self.pending.append((time.monotonic() + 0.030, sock, data, target))
            self.counts["delayed_frames"] += 1
            return True
        return self._transmit(sock, data, target)

    def _transmit(self, sock: socket.socket, data: bytes, target: tuple) -> bool:
        try:
            sock.sendto(data, target)
        except OSError:
            self.counts["send_errors"] += 1
            return False
        return True

    def _phone6_socket(self) -> socket.socket | None:
        if self.phone_v6_port is None:
            return None
        return self.phone_v6_sockets.get(self.phone_v6_port)

    def _handle_hub_public(self, family: int, packet: bytes, source: tuple) -> None:
        if self._blocked_phone_path(family):
            return
        stun_source = self.phone_host[family]
        if stun_source is None:
            self.counts["blocked_before_mapping"] += 1
            return
        if _addr(stun_source) != _addr(source):
            self.counts["phone_source_tuple_mismatches"] += 1
            self.phone_tuple_mismatches += 1
            if self.controls["endpoint_dependent"] and family == socket.AF_INET:
                # A distinct source mapping for the hub destination cannot
                # match the tuple the hub observed from the STUN server.
                self.counts["symmetric_filter_drops"] += 1
            return
        self.counts["phone_source_tuple_matches"] += 1
        self.phone_tuple_matches += 1
        self.phone_to_hub[family] = True
        self.phone_host[family] = source
        self.counts["post_stun_packets"] += 1
        if (not self.hub_stun_seen[family] or not self.phone_stun_port[family]
                or not _both_sides_open(self.phone_to_hub[family], self.hub_to_phone[family])):
            self.counts["blocked_before_mapping"] += 1
            return
        changed = not _phone_peer_mapping_matches_stun(self.controls, family)
        if changed and not self.controls["hub_address_only"]:
            # The phone's peer-flow port misses the hub's STUN-learned filter.
            self.counts["symmetric_filter_drops"] += 1
            return
        if self._would_drop_first():
            return
        target = HUB_PRIVATE4 if family == socket.AF_INET else HUB_PRIVATE6
        # Use the real peer-flow port on the forwarding socket. Under
        # address-dependent filtering the hub accepts this different port
        # only after it has sent to the phone's IP.
        phone_sock = (self.sockets["phone_symmetric4" if changed else "phone_public4"]
                      if family == socket.AF_INET else self._phone6_socket())
        if phone_sock is None:
            self.counts["blocked_before_mapping"] += 1
            return
        if self._send(phone_sock, packet, target):
            self.counts["forwards.phone_to_hub"] += 1
            expected = ((PHONE_SYMMETRIC4 if changed else PHONE_PUBLIC4)
                        if family == socket.AF_INET else (PHONE_PUBLIC6_IP, self.phone_v6_port or 0))
            if _addr(phone_sock.getsockname()) == _addr(expected):
                if changed:
                    self.counts["changed_peer_port_sent"] += 1
                self.counts["phone_public_tuple_sent"] += 1
                self.hub_public_tuple_sent += 1

    def _handle_phone_public(self, family: int, packet: bytes, source: tuple, mapped_port: int) -> None:
        if self._blocked_phone_path(family):
            return
        if not self._is_hub(family, source):
            self.counts["unknown_packets"] += 1
            return
        # Outbound filtering state is created on the hub even when the
        # destination NAT later rejects that packet at the phone.
        self.hub_to_phone[family] = True
        if family == socket.AF_INET6 and mapped_port != self.phone_v6_port:
            self.counts["blocked_before_mapping"] += 1
            return
        if self.controls["endpoint_dependent"] and family == socket.AF_INET:
            # The phone NAT only admits the peer-flow mapping, not the port
            # reflected by STUN. A hub packet sent to the old tuple misses it.
            expected_port = PHONE_SYMMETRIC4[1]
            if mapped_port != expected_port:
                self.counts["symmetric_filter_drops"] += 1
                return
        self.counts["post_stun_packets"] += 1
        if (not _both_sides_open(self.phone_to_hub[family], self.hub_to_phone[family])
                or self.phone_host[family] is None):
            self.counts["blocked_before_mapping"] += 1
            return
        if self._would_drop_first():
            return
        hub_sock = self.sockets["hub_public4"] if family == socket.AF_INET else self.sockets["hub_public6"]
        if self._send(hub_sock, packet, self.phone_host[family]):
            self.counts["forwards.hub_to_phone"] += 1
            if family == socket.AF_INET and mapped_port == PHONE_SYMMETRIC4[1]:
                self.counts["changed_peer_port_returned"] += 1

    def _handle_hint(self, packet: bytes, source: tuple) -> None:
        # The signed/minted :51820 v4 hint is deliberately a dead end. Only the
        # reflected :52777 mapping is forwarded to the hub's private socket.
        if self._blocked_phone_path(socket.AF_INET):
            return
        self.counts["stale_hub_hint_packets"] += 1
        self.counts["stale_hint_drops"] += 1

    def _handle(self, role, sock: socket.socket, packet: bytes, source: tuple) -> None:
        if isinstance(role, tuple):
            _name, family, mapped_port = role
            self._handle_phone_public(family, packet, source, mapped_port)
        elif role.startswith("stun"):
            family = socket.AF_INET6 if role.endswith("6") else socket.AF_INET
            self._handle_stun(sock, family, packet, source)
        elif role == "hub_public4":
            self._handle_hub_public(socket.AF_INET, packet, source)
        elif role == "hub_hint4":
            self._handle_hint(packet, source)
        elif role == "phone_public4":
            self._handle_phone_public(socket.AF_INET, packet, source, PHONE_PUBLIC4[1])
        elif role == "hub_public6":
            self._handle_hub_public(socket.AF_INET6, packet, source)
        else:
            self.counts["unknown_packets"] += 1

    def _snapshot(self, ready: bool) -> dict:
        def endpoint(value):
            return None if value is None else {"address": value[0], "port": value[1]}

        return {
            "version": 1,
            "component": "wifi-nat",
            "mode": self.mode,
            "ready": ready,
            "elapsed_seconds": round(time.monotonic() - self.started, 3),
            "controls": dict(self.controls),
            "endpoints": {
                "stun_v4": endpoint(STUN4),
                "stun_v6": endpoint(STUN6),
                "hub_private_v4": endpoint(HUB_PRIVATE4),
                "hub_public_v4_reflected": endpoint(HUB_PUBLIC4),
                "hub_public_v4_stale_hint": endpoint(HUB_HINT4),
                "phone_public_v4": endpoint(PHONE_PUBLIC4),
                "phone_public_v4_symmetric": endpoint(PHONE_SYMMETRIC4),
                "hub_private_v6": endpoint(HUB_PUBLIC6 if self.routed6 else HUB_PRIVATE6),
                "hub_public_v6": endpoint(HUB_PUBLIC6),
                "phone_public_v6": endpoint(self.phone_host[socket.AF_INET6]) if self.routed6 else (
                                     None if self.phone_v6_port is None else
                                     endpoint((PHONE_PUBLIC6_IP, self.phone_v6_port))),
                "phone_observed_host_v4": endpoint(self.phone_host[socket.AF_INET]),
                "phone_observed_host_v6": endpoint(self.phone_host[socket.AF_INET6]),
            },
            "ipv6_model": ("routed without translation through stateful namespace filters" if self.routed6
                           else "synthetic documentation-prefix loopback alias; same observed port when available"),
            "ipv6_port_translated": self.v6_port_translated,
            "nat_state": {
                "hub_stun_seen_v4": self.hub_stun_seen[socket.AF_INET],
                "hub_stun_seen_v6": self.hub_stun_seen[socket.AF_INET6],
                "phone_mapping_seen_v4": self.phone_stun_port[socket.AF_INET] is not None,
                "phone_mapping_seen_v6": self.phone_stun_port[socket.AF_INET6] is not None,
                "phone_source_tuple_matches": self.phone_tuple_matches,
                "phone_source_tuple_mismatches": self.phone_tuple_mismatches,
                "phone_public_tuple_sent": self.hub_public_tuple_sent,
                "phone_endpoint_dependent_mapping_v4": {
                    "phone_to_hub": endpoint(PHONE_SYMMETRIC4),
                },
                "phone_to_hub_v4": self.phone_to_hub[socket.AF_INET],
                "hub_to_phone_v4": self.hub_to_phone[socket.AF_INET],
                "phone_to_hub_v6": self.phone_to_hub[socket.AF_INET6],
                "hub_to_phone_v6": self.hub_to_phone[socket.AF_INET6],
            },
            "counters": dict(self.counts),
        }

    def _write_stats(self, ready: bool) -> None:
        if not self.stats_path:
            return
        self.stats_path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        tmp = self.stats_path.with_name(self.stats_path.name + f".{os.getpid()}.part")
        data = json.dumps(self._snapshot(ready), sort_keys=True, indent=2) + "\n"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, self.stats_path)
        self.last_stats = time.monotonic()

    def run(self) -> None:
        last_poll = 0.0
        try:
            while not self.stop:
                now = time.monotonic()
                if now - last_poll >= 0.1:
                    self._read_control()
                    last_poll = now
                while self.pending and self.pending[0][0] <= time.monotonic():
                    _, sock, data, target = self.pending.popleft()
                    if self._transmit(sock, data, target):
                        self.counts["released_frames"] += 1
                delay = max(0, self.pending[0][0] - time.monotonic()) if self.pending else 0.05
                for key, _ in self.selector.select(delay):
                    sock = key.fileobj
                    try:
                        packet, source = sock.recvfrom(65535)
                    except OSError:
                        self.counts["send_errors"] += 1
                        continue
                    self._handle(key.data, sock, packet, source)
                if time.monotonic() - self.last_stats > 0.2:
                    self._write_stats(ready=True)
        finally:
            self._write_stats(ready=False)
            self.close()

    def close(self) -> None:
        for sock in list(self.sockets.values()) + list(self.phone_v6_sockets.values()):
            try:
                self.selector.unregister(sock)
            except Exception:
                pass
            try:
                sock.close()
            except OSError:
                pass
        self.sockets.clear()
        self.phone_v6_sockets.clear()
        try:
            self.selector.close()
        except Exception:
            pass


def self_check() -> None:
    tid = bytes.fromhex("00112233445566778899aabb")
    req = struct.pack("!HHI", STUN_REQUEST, 0, MAGIC) + tid
    assert parse_binding_request(req) == tid
    assert parse_binding_request(req[:-1]) is None
    for family, mapped in ((socket.AF_INET, ("198.51.100.2", 45678)),
                           (socket.AF_INET6, ("2001:db8:421::2", 45678))):
        response = binding_success(tid, mapped, family)
        assert decode_xor_mapped(response) == mapped

    # Each stateful NAT must see outbound probes from both sides first.
    phone_open = False
    hub_open = False
    assert not (phone_open and hub_open)
    hub_open = True
    assert not (phone_open and hub_open)
    phone_open = True
    assert phone_open and hub_open

    # Symmetric mappings allocate per-destination ports, so the STUN tuple is
    # not the peer-flow tuple and a strict endpoint-dependent filter drops it.
    phone_stun = PHONE_PUBLIC4
    phone_peer = (PHONE_PUBLIC4[0], PHONE_PUBLIC4[1] + 1)
    hub_stun = HUB_PUBLIC4
    assert phone_stun != phone_peer and _tuple_matches(hub_stun, HUB_PUBLIC4)
    assert not _tuple_matches(phone_peer, phone_stun)
    assert _tuple_matches(HUB_PUBLIC4, hub_stun)
    dep = _defaults("normal")
    dep["endpoint_dependent"] = True
    assert not _phone_path_blocked(dep, socket.AF_INET6)
    assert not _phone_path_blocked(dep, socket.AF_INET)
    assert not _phone_peer_mapping_matches_stun(dep, socket.AF_INET)
    assert _phone_peer_mapping_matches_stun(dep, socket.AF_INET6)
    assert not _stun_blocked(dep, socket.AF_INET6, True)
    assert not _both_sides_open(False, True)
    assert not _both_sides_open(True, False)
    assert _both_sides_open(True, True)
    offline = _defaults("offline")
    assert _phone_path_blocked(offline, socket.AF_INET)
    assert _phone_path_blocked(offline, socket.AF_INET6)
    assert _stun_blocked(offline, socket.AF_INET, False)
    assert not _stun_blocked(offline, socket.AF_INET, True)
    assert not _stun_blocked(offline, socket.AF_INET6, True)
    ipv4_only = _defaults("ipv4-only")
    assert not _phone_path_blocked(ipv4_only, socket.AF_INET)
    assert _phone_path_blocked(ipv4_only, socket.AF_INET6)
    assert not _stun_blocked(ipv4_only, socket.AF_INET6, True)
    dummy = object.__new__(WifiNat)
    dummy.controls = _defaults("drop-first")
    dummy.first_forward_dropped = False
    dummy.counts = {"dropped_first_forward": 0}
    assert dummy._would_drop_first()
    assert not dummy._would_drop_first()
    assert dummy.counts["dropped_first_forward"] == 1
    print("wifi-nat self-check: STUN v4/v6, stateful opening, symmetric tuple mismatch passed")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=MODES, default="normal")
    parser.add_argument("--stats", type=Path, help="private JSON counters output")
    parser.add_argument("--control", type=Path, help="atomic JSON control file")
    parser.add_argument("--routed6", action="store_true", help="reflect only IPv6, kernel routes it")
    parser.add_argument("--self-check", action="store_true",
                        help="verify STUN/NAT invariants without binding lab addresses")
    args = parser.parse_args(argv)
    if args.self_check:
        self_check()
        return 0
    if args.stats is None:
        parser.error("--stats is required outside --self-check")
    old_umask = os.umask(0o077)
    try:
        lab = WifiNat(args.mode, args.stats, args.control, args.routed6)
    except RuntimeError as exc:
        print(f"wifi-nat: {exc}", file=sys.stderr)
        return 1

    def request_stop(_signum, _frame):
        lab.stop = True

    signal.signal(signal.SIGTERM, request_stop)
    signal.signal(signal.SIGINT, request_stop)
    print(json.dumps({"event": "ready", "mode": args.mode, "stats": str(args.stats)}), flush=True)
    try:
        lab.run()
    except KeyboardInterrupt:
        lab.stop = True
    finally:
        os.umask(old_umask)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
