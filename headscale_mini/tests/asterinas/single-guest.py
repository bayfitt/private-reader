#!/usr/bin/env python3
"""Prove one real Tor-backed Reader request against one Asterinas guest."""
import json
import os
from pathlib import Path
import re
import runpy
import subprocess as sp
import sys
import tempfile
import time

LIVE = runpy.run_path(str(Path(__file__).with_name("live-guest.py")))
P = LIVE["P"]
require, run, sha = LIVE["require"], LIVE["run"], LIVE["sha"]
boot, stop, wait_for = LIVE["boot"], LIVE["stop"], LIVE["wait_for"]

HUB = "127.0.0.1:51820"
PASSAGE = "/api/v3/texts/Genesis%201%3A1?version=hebrew&version=english"
READ = re.compile(r"^mode=(tor|expect-fallback) route=tor-wireguard status=200 content_type=application/json "
                  r"body_bytes=([1-9][0-9]*) sha256=([a-f0-9]{64})$", re.M)
TIMING = re.compile(r"^timing lease=fresh registration_ms=(\d+) enrollment_ms=(\d+) "
                    r"first_read_ms=(\d+) digest_asserted=true$", re.M)
CACHED_TIMING = re.compile(r"^timing lease=cached registration_ms=not-performed "
                           r"enrollment_ms=not-performed first_read_ms=(\d+) digest_asserted=true$", re.M)


def provision(work, build, mint):
    admin, probe = build / "asterinas", build / "arti-probe"
    keys, broker = work / "keys", work / "reader"
    root, invite, slots = work / "invite-root", work / "invite", work / "reader.slots"
    run(mint, "new-root", root)
    node = run(admin, "hub-init", keys)
    run(admin, "init", broker)
    recovery = run(mint, "new-discovery", work / "provision.auth")
    config = {
        "hub_key": node, "endpoint": HUB, "sync_bind": "127.0.0.1:9000",
        "sync_hub": HUB, "discovery": [recovery],
    }
    config_path = broker / "config.json"
    config_path.write_text(json.dumps(config))
    run(admin, "pair-hub", broker, keys)
    run(admin, "check-pair", broker, keys)
    run(probe, "provision-onion", broker)
    run(mint, "issue", admin, broker, root, "1", invite, HUB)
    bundle = invite / "bootstrap.json"
    run(mint, "check", bundle)
    pairing = json.loads(bundle.read_bytes())
    issued = json.loads(config_path.read_bytes())
    require(pairing["max_uses"] == 1 and pairing["token"] and pairing["discovery_key"]
            and issued["discovery"][0] == recovery and len(issued["discovery"]) == 2,
            "expected one signed restricted-discovery invitation")
    issued["discovery"].remove(recovery)
    config_path.write_text(json.dumps(issued))
    run(admin, "check", broker)
    run(admin, "pack-raw", broker, slots)
    return bundle, P["make_state"](work, slots, hub_keys=keys)


def guest_ready(serial):
    content = serial.read_bytes()
    if re.search(rb"panicked at|Kernel panic|Oops:|startup or service failure|puzzle-init: stopped", content):
        raise RuntimeError("single-guest startup failed, see private serial log")
    return all(marker in content for marker in (
        b"puzzle-init: create on / returned EROFS",
        b"reader-hub: verified snapshot",
        b"reader-hub: IPv4 UDP listener ready",
        b"headscale_mini: guest seccomp active before Tokio",
        b"headscale_mini: Tor bootstrap complete",
        b"headscale_mini: restricted service launched",
    ))


def read_passage(client, mode, bundle, state, log_path, expected, vm):
    started = time.monotonic()
    with log_path.open("xb") as log:
        reader = sp.Popen([client, mode, bundle, state], stdin=sp.DEVNULL,
                          stdout=log, stderr=sp.STDOUT,
                          env={**os.environ, "READER_SMOKE_EXPECTED_SHA256": expected})
    try:
        wait_for(lambda: reader.poll() is not None, 360, [("guest", vm)], "Reader passage")
        elapsed = round(time.monotonic() - started, 3)
        log = log_path.read_text()
        match = READ.search(log)
        require(reader.returncode == 0 and match is not None
                and match[1] == mode and match[3] == expected,
                f"Reader failed to return the expected passage, see {log_path.name}")
        return log, int(match[2]), elapsed
    finally:
        stop(reader)


def exercise(work, candidate, build, client, out, hub, snapshot, pin, expected, mint, packer,
             check_reconnect):
    image = candidate / "image"
    run("sha256sum", "-c", "SHA256SUMS", cwd=image)
    run("sha256sum", "-c", "SHA256SUMS", cwd=build)
    require(sha(snapshot / "manifest.bin") == pin, "fixture manifest pin mismatch")
    local = run(hub, "verify", snapshot, pin, PASSAGE).splitlines()[-1].split("\t")
    require(local[:2] == ["200", "application/json"] and local[-1] == expected,
            "the local snapshot API disagrees with the pinned passage")
    bundle, state = provision(work, build, mint)
    print("Provisioned one disposable invite and ext2 state image", flush=True)
    root, puzzlefs_pin, _ = P["pack_root"](
        image, build / "init", packer, out, work, sha(image / "SHA256SUMS"),
        binary=build / "asterinas", hub=(hub, snapshot, pin),
    )
    root_sha = sha(root)
    kernel = image / "vmlinux"
    config = P["config"](root, state, kernel, puzzlefs_pin)
    config["boot-source"]["boot_args"] = config["boot-source"]["boot_args"].replace(
        "hsm.smoke=1", "hsm.smoke=0 hsm.single_guest=1 hsm.iface=eth0 hsm.ip=10.0.2.15 "
                       "hsm.netmask=255.255.255.0 hsm.gateway=10.0.2.2")
    config["network-interfaces"] = [{"iface_id": "eth0", "host_dev_name": "guest",
                                     "guest_mac": "06:00:ac:10:00:0f"}]
    vm_config = work / "fc.json"
    vm_config.write_text(json.dumps(config))
    serial, client_log = out / "serial.log", out / "client.log"
    vm = None
    reconnect_ms = None
    try:
        started = time.monotonic()
        vm = boot(image, vm_config, work, serial)
        wait_for(lambda: guest_ready(serial), 360, [("guest", vm)], "guest catalog and Tor service launch")
        guest_ready_sec = round(time.monotonic() - started, 3)
        print(f"Guest verified its catalog and launched the onion service in {guest_ready_sec:.3f}s",
              flush=True)
        mode = "expect-fallback" if check_reconnect else "tor"
        mobile = work / "mobile"
        log, body_bytes, request_sec = read_passage(client, mode, bundle, mobile, client_log,
                                                    expected, vm)
        timing = TIMING.search(log)
        require(timing is not None and log.count("Enrollment token removed from app state") == 1,
                "Reader did not complete its first enrollment, see private client log")
        require(vm.poll() is None and guest_ready(serial)
                and re.search(rb"reader-hub: installed generation \d+, peers=1", serial.read_bytes()),
                "no evidence of the guest hub accepting a signed peer grant")
        print("One enrolled Reader fetched the matching passage over Tor WireGuard", flush=True)
        if check_reconnect:
            restarted, _, _ = read_passage(client, mode, bundle, mobile, out / "client-reconnect.log",
                                           expected, vm)
            cached = CACHED_TIMING.search(restarted)
            require(cached is not None and "Tor registration started" not in restarted,
                    "Reader did not reuse its enrollment, see private reconnect log")
            reconnect_ms = int(cached[1])
            print("Restarted Reader reused its enrollment and verified a second passage response",
                  flush=True)
    finally:
        stop(vm)
    require(sha(root) == root_sha, "read-only PuzzleFS disk changed")
    (out / "e2fsck.log").write_text(run("/usr/sbin/e2fsck", "-fn", state) + "\n")
    (out / "result.json").write_text(json.dumps({
        "guests": 1, "restricted_onion": True, "route": "tor-wireguard",
        "issued_invites": 1, "enrollments": 1, "passage_sha256": expected,
        "passage_bytes": body_bytes, "snapshot_manifest_sha256": pin,
        "puzzlefs_manifest_sha256": puzzlefs_pin, "puzzlefs_sha256": root_sha,
        "kernel_sha256": sha(kernel), "hub_sha256": sha(hub), "client_sha256": sha(client),
        "broker_sha256": sha(build / "asterinas"), "guest_ready_sec": guest_ready_sec,
        "registration_ms": int(timing[1]), "enrollment_ms": int(timing[2]),
        "first_verified_read_ms": int(timing[3]),
        "automatic_fallback": check_reconnect, "cached_reconnect_read_ms": reconnect_ms,
        "client_enroll_and_read_sec": request_sec, "ext2_check": True,
    }, indent=2) + "\n")


def main():
    os.umask(0o077)
    require(os.getuid() == 0 and Path("/proc/self/uid_map").read_text().split()[-1] == "1"
            and "CapEff:\t0000000000000000" in Path("/proc/self/status").read_text()
            and "10.0.2.2/24" in run("ip", "-4", "addr", "show", "guest")
            and "uplink" in run("ip", "-4", "route", "show", "default"),
            "use live-net.sh's private unprivileged namespace")
    mounts = (line.split() for line in Path("/proc/self/mountinfo").read_text().splitlines())
    require(any(fields[4] == "/tmp" and fields[fields.index("-") + 1] == "tmpfs" for fields in mounts),
            "disposable identity and ext2 disk require a private tmpfs")
    candidate, build, client, out, hub, snapshot, pin, expected, mint, packer, *options = sys.argv[1:]
    require(options in ([], ["--check-reconnect"]), "unknown test option")
    require(all(re.fullmatch("[a-f0-9]{64}", digest) for digest in (pin, expected)),
            "missing SHA-256 fixture pins")
    with tempfile.TemporaryDirectory(prefix="single-guest-", dir="/tmp") as tmp:
        exercise(Path(tmp), *(Path(s) for s in (candidate, build, client, out, hub, snapshot)),
                 pin, expected, Path(mint), Path(packer), bool(options))


if __name__ == "__main__":
    main()
