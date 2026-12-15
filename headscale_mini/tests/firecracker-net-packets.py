#!/usr/bin/env python3
"""Small packet helpers for the private QEMU firewall lab."""

import argparse
import fcntl
import ipaddress
import os
import select
import socket
import struct
import time


TUNSETIFF = 0x400454CA
IFF_TAP = 0x0002
IFF_NO_PI = 0x1000
ETH_P_IP = 0x0800


def checksum(data):
    if len(data) & 1:
        data += b"\0"
    words = struct.unpack("!%dH" % (len(data) // 2), data)
    total = sum(words)
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return (~total) & 0xFFFF


def frame(src_mac, dst_mac, src_ip, dst_ip, protocol, src_port, dst_port):
    src = ipaddress.IPv4Address(src_ip).packed
    dst = ipaddress.IPv4Address(dst_ip).packed
    if protocol == "udp":
        payload = b"lab"
        transport = struct.pack("!HHHH", src_port, dst_port, 8 + len(payload), 0) + payload
        proto = socket.IPPROTO_UDP
    elif protocol == "tcp":
        transport = struct.pack("!HHLLBBHHH", src_port, dst_port, 0x10203040, 0,
                                5 << 4, 0x02, 65535, 0, 0)
        pseudo = src + dst + struct.pack("!BBH", 0, socket.IPPROTO_TCP, len(transport))
        transport = transport[:16] + struct.pack("!H", checksum(pseudo + transport)) + transport[18:]
        proto = socket.IPPROTO_TCP
    else:
        raise ValueError("protocol must be tcp or udp")
    total_len = 20 + len(transport)
    header = struct.pack("!BBHHHBBH4s4s", 0x45, 0, total_len, 1, 0, 64, proto,
                         0, src, dst)
    header = header[:10] + struct.pack("!H", checksum(header)) + header[12:]
    ethernet = bytes.fromhex(dst_mac.replace(":", "")) + bytes.fromhex(src_mac.replace(":", ""))
    return ethernet + struct.pack("!H", ETH_P_IP) + header + transport


def tap_open(name):
    fd = os.open("/dev/net/tun", os.O_RDWR)
    request = struct.pack("16sH", name.encode(), IFF_TAP | IFF_NO_PI)
    fcntl.ioctl(fd, TUNSETIFF, request)
    return fd


def decode_udp(frame_bytes):
    if len(frame_bytes) < 42 or frame_bytes[12:14] != b"\x08\x00":
        return None
    ip = frame_bytes[14:]
    ihl = (ip[0] & 0x0F) * 4
    if ip[9] != socket.IPPROTO_UDP or len(ip) < ihl + 8:
        return None
    src = str(ipaddress.IPv4Address(ip[12:16]))
    dst = str(ipaddress.IPv4Address(ip[16:20]))
    sport, dport = struct.unpack("!HH", ip[ihl:ihl + 4])
    return src, sport, dst, dport


def tap_send(args, roundtrip=False):
    fd = tap_open(args.ifname)
    try:
        packet = frame(args.src_mac, args.dst_mac, args.src_ip, args.dst_ip,
                       args.protocol, args.src_port, args.dst_port)
        os.write(fd, packet)
        if not roundtrip:
            return
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            remaining = deadline - time.monotonic()
            ready, _, _ = select.select([fd], [], [], max(0, remaining))
            if not ready:
                break
            frame_bytes = os.read(fd, 65536)
            reply = decode_udp(frame_bytes)
            if reply == (args.dst_ip, args.dst_port, args.src_ip, args.src_port):
                print(f"TAP received established reply {reply[0]}:{reply[1]} -> {reply[2]}:{reply[3]}")
                return
            if reply is not None:
                print(f"TAP observed unexpected UDP packet {reply}")
        raise RuntimeError("expected UDP reply did not reach the guest TAP")
    finally:
        os.close(fd)


def link_send(args):
    packet = frame(args.src_mac, args.dst_mac, args.src_ip, args.dst_ip,
                   args.protocol, args.src_port, args.dst_port)
    sock = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(ETH_P_IP))
    sock.bind((args.ifname, 0))
    sock.sendto(packet, (args.ifname, socket.htons(ETH_P_IP)))


def hub_echo(args):
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind((args.address, args.port))
    sock.settimeout(10)
    while True:
        data, peer = sock.recvfrom(4096)
        print(f"hub received {len(data)} bytes from {peer[0]}:{peer[1]}", flush=True)
        sock.sendto(b"reply", peer)
        if not args.loop:
            return


def raw_send(args):
    src = ipaddress.IPv4Address(args.src_ip).packed
    dst = ipaddress.IPv4Address(args.dst_ip).packed
    payload = b"spoof"
    udp = struct.pack("!HHHH", args.src_port, args.dst_port, 8 + len(payload), 0) + payload
    header = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 20 + len(udp), 2, 0, 64,
                         socket.IPPROTO_UDP, 0, src, dst)
    header = header[:10] + struct.pack("!H", checksum(header)) + header[12:]
    sock = socket.socket(socket.AF_INET, socket.SOCK_RAW, socket.IPPROTO_RAW)
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_HDRINCL, 1)
    sock.sendto(header + udp, (args.dst_ip, 0))


def relay_sniff(args):
    sock = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(ETH_P_IP))
    sock.bind((args.ifname, 0))
    sock.settimeout(6)
    while True:
        packet, _ = sock.recvfrom(65536)
        if len(packet) < 54 or packet[12:14] != b"\x08\x00":
            continue
        ip = packet[14:]
        ihl = (ip[0] & 0x0F) * 4
        if ip[9] != socket.IPPROTO_TCP or len(ip) < ihl + 20:
            continue
        src = str(ipaddress.IPv4Address(ip[12:16]))
        dst = str(ipaddress.IPv4Address(ip[16:20]))
        sport, dport = struct.unpack("!HH", ip[ihl:ihl + 4])
        if (src, dst, dport) == (args.expected_src, args.dst_ip, args.dst_port):
            print(f"relay observed NATed TCP {src}:{sport} -> {dst}:{dport}")
            return


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="mode", required=True)
    for name in ("tap-send", "tap-roundtrip"):
        command = sub.add_parser(name)
        command.add_argument("ifname")
        command.add_argument("src_mac")
        command.add_argument("dst_mac")
        command.add_argument("src_ip")
        command.add_argument("dst_ip")
        command.add_argument("protocol", choices=("tcp", "udp"))
        command.add_argument("src_port", type=int)
        command.add_argument("dst_port", type=int)
    command = sub.add_parser("hub-echo")
    command.add_argument("address")
    command.add_argument("port", type=int)
    command.add_argument("--loop", action="store_true")
    command = sub.add_parser("link-send")
    command.add_argument("ifname")
    command.add_argument("src_mac")
    command.add_argument("dst_mac")
    command.add_argument("src_ip")
    command.add_argument("dst_ip")
    command.add_argument("protocol", choices=("tcp", "udp"))
    command.add_argument("src_port", type=int)
    command.add_argument("dst_port", type=int)
    command = sub.add_parser("raw-send")
    command.add_argument("src_ip")
    command.add_argument("dst_ip")
    command.add_argument("src_port", type=int)
    command.add_argument("dst_port", type=int)
    command = sub.add_parser("relay-sniff")
    command.add_argument("ifname")
    command.add_argument("expected_src")
    command.add_argument("dst_ip")
    command.add_argument("dst_port", type=int)
    args = parser.parse_args()
    if args.mode == "tap-send":
        tap_send(args)
    elif args.mode == "tap-roundtrip":
        tap_send(args, roundtrip=True)
    elif args.mode == "hub-echo":
        hub_echo(args)
    elif args.mode == "link-send":
        link_send(args)
    elif args.mode == "raw-send":
        raw_send(args)
    elif args.mode == "relay-sniff":
        relay_sniff(args)


if __name__ == "__main__":
    main()
