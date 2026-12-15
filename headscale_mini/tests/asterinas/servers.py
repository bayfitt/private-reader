#!/usr/bin/env python3
"""Run only the two server roles with disposable keys in the live lab."""
import base64
import json
import hashlib
import http.client
import socket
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
run, require, sha = P["run"], P["require"], P["sha"]
stop, wait = LIVE["stop"], LIVE["wait_for"]



def configure_reference(work):
    # Only a local independent WireGuard test peer. Secret bytes stay on
    # tmpfs or in the test namespace's private UAPI socket.
    key = (work / "wire-peer/wireguard.key").read_bytes().hex()
    peer = (work / "hub.node").read_text().removeprefix("nodekey:")
    psk = (work / "peer.psk").read_bytes().hex()
    with socket.socket(socket.AF_UNIX) as uapi:
        uapi.settimeout(5)
        uapi.connect("/run/wireguard/wg-check.sock")
        uapi.sendall((f"set=1\nprivate_key={key}\nreplace_peers=true\npublic_key={peer}\n"
                      f"preshared_key={psk}\nendpoint=10.0.2.2:51820\nallowed_ip=100.64.0.1/32\n\n").encode())
        require(uapi.makefile("rb").readline() == b"errno=0\n", "WireGuard reference setup failed")


def check_routes(out, label, which=None):
    rows = json.loads(Path("/golden.json").read_text())["results"]
    require(len(rows) == 13, "need released reference")
    if which is not None:
        rows = [rows[x] for x in which]
    passed = []
    for row in rows:
        conn = http.client.HTTPConnection("100.64.0.1", 8080, timeout=15)
        try:
            conn.request("GET", row["target"], headers={"Connection": "close"})
            reply = conn.getresponse()
            body = reply.read(12_000_001)
            require((reply.status, reply.getheader("Content-Type"), len(body), hashlib.sha256(body).hexdigest())
                    == (row["status"], row["content_type"], row["body_bytes"], row["body_sha256"]),
                    f"mismatch {row['id']}: HTTP {reply.status}, length={len(body)}")
            require(int(reply.getheader("Content-Length")) == len(body), "wrong content length")
            passed.append({"id": row["id"], "status": reply.status, "bytes": len(body),
                           "sha256": hashlib.sha256(body).hexdigest()})
            (out / f"{label}.json").write_text(json.dumps(passed, indent=2) + "\n")
        except Exception as err:
            raise RuntimeError(f"failed {label} {row['id']}") from err
        finally:
            conn.close()
    return len(passed)


def provision(build, work):
    admin, tool = build / "asterinas", build / "arti-probe"
    broker, keys = work / "reader", work / "keys"
    node = run(admin, "hub-init", keys)
    if Path("/fixture/seed").is_file():
        (work / "hub.node").write_text(node)
        (work / "peer.node").write_text(run(admin, "hub-init", work / "wire-peer"))
        output = run("/fixture/seed", "--exact", "lab::seed_empty_lab", "--ignored", cwd=work)
        require("1 passed" in output, "reference peer not created")
        configure_reference(work)
    else:
        run(admin, "init", broker)
    # A second, unrelated X25519 public key is authorized for this test only.
    # No phone, credentials or client binaries are needed for server readiness.
    auth = bytes.fromhex(run(admin, "hub-init", work / "auth").removeprefix("nodekey:"))
    descriptor = base64.b32encode(auth).decode().lower().rstrip("=")
    cfg = {"hub_key": node, "endpoint": "192.0.2.1:51820", "sync_bind": "10.0.2.15:9000",
           "sync_hub": "10.0.2.2:51820", "discovery": ["descriptor:x25519:" + descriptor]}
    (broker / "config.json").write_text(json.dumps(cfg))
    run(admin, "pair-hub", broker, keys)
    run(admin, "pair-hub", broker, keys)  # retry is idempotent
    run(admin, "check-pair", broker, keys)
    run(admin, "check", broker)
    # Exercise stopped-state invitation handling. Never log a token.
    sp.run([admin, "issue", broker], check=True, stdout=sp.DEVNULL)
    require(run(admin, "abort-invites", broker).startswith("Invalidated 1 "), "invite invalidation")
    run(tool, "provision-onion", broker)
    run(admin, "pack-raw", broker, work / "reader.slots")
    disk = P["make_state"](work, work / "reader.slots")
    return keys, disk, sha(broker / "hostname")


def verify_disk(work, admin, disk, identity, index):
    run("/usr/sbin/e2fsck", "-fn", disk)
    raw, recovered = work / f"disk-{index}.slots", work / f"restore-{index}"
    P["debugfs"](disk, f"dump /reader.slots {raw}")
    raw.chmod(0o600)
    run(admin, "unpack-raw", raw, recovered)
    reader = recovered / "reader"
    run(admin, "check", reader)
    require(sha(reader / "hostname") == identity, "onion identity changed")
    require((reader / "arti/keystore").is_dir(), "missing keystore")
    require(not (reader / "cache").exists(), "disposable cache in persistent slots")
    return reader


def exercise(work, candidate, build, hub, out, snapshot, pin):
    image = candidate / "image"
    release = candidate / "release-test"
    root, kernel = release / "rootfs.pzfs", image / "vmlinux"
    gates = json.loads((release / "root-checks.json").read_text())
    offline = json.loads((candidate / "probe/boots/offline-boot.json").read_text())
    run("sha256sum", "-c", "SHA256SUMS", cwd=image)
    run("sha256sum", "-c", "SHA256SUMS", cwd=build)
    require(gates["boots"] == 7 and offline["boots"] == 2 and offline["ext2_check"]
            and gates["ext2_check"] and gates["replacement_rejected"]
            and gates["manifest_tamper_rejected"] and gates["snapshot_bytes_preserved"]
            and sha(root) == gates["root_sha256"]
            and sha(kernel) == gates["kernel_sha256"] == offline["kernel_sha256"]
            and sha(build / "asterinas") == gates["broker_sha256"] == sha(image / "bin/headscale_mini")
            and (release / "manifest.sha256").read_text().strip() == gates["manifest_sha256"],
            "candidate mismatch or incomplete offline verification")
    reference = Path("/fixture/seed").is_file()
    count = int(reference)
    routes = {}
    keys, disk, identity = provision(build, work)
    config = P["config"](root, disk, kernel, gates["manifest_sha256"])
    config["boot-source"]["boot_args"] = config["boot-source"]["boot_args"].replace(
        "hsm.smoke=1", "hsm.smoke=0 hsm.iface=eth0 hsm.ip=10.0.2.15 hsm.netmask=255.255.255.0 hsm.gateway=10.0.2.2")
    config["network-interfaces"] = [{"iface_id": "eth0", "host_dev_name": "guest",
                                     "guest_mac": "06:00:ac:10:00:0f"}]
    path = work / "firecracker.json"
    path.write_text(json.dumps(config))
    events = {}
    start = time.monotonic()

    def mark(stage):
        events[stage] = round(time.monotonic() - start, 3)
        print(stage, events[stage], flush=True)

    hublog = out / "hub.log"
    vm = data = None
    try:
        with hublog.open("xb") as log:
            data = sp.Popen([hub, "serve", keys, snapshot, pin, "10.0.2.2"],
                            stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT)
        wait(lambda: b"UDP listener ready" in hublog.read_bytes(), 180, [("hub", data)], "snapshot")
        mark("verified_corpus")
        generations = []
        for index in (1, 2):
            serial = out / f"serial-{index}.log"
            vm = LIVE["boot"](image, path, work, serial)
            mark(f"boot{index}")
            procs = [("broker", vm), ("hub", data)]
            wait(lambda: b"hub acknowledged generation " in serial.read_bytes(), 45, procs, "signed hub ACK")
            seq = int(re.search(rb"hub acknowledged generation (\d+), peers=" + str(count).encode(), serial.read_bytes())[1])
            require(f"installed generation {seq}, peers={count}" in hublog.read_text(), "missing installation")
            require(not generations or seq > generations[-1], "registry rolled back")
            generations.append(seq)
            mark(f"ack{index}")
            if reference:
                routes[f"live{index}"] = check_routes(out, f"live{index}", None if index == 1 else (0, 2, 7))
                mark(f"wireguard{index}")
            wait(lambda: LIVE["check_guest"](serial), 300, procs, "Arti bootstrap")
            mark(f"tor{index}")
            wait(lambda: b"onion status " in serial.read_bytes() and b"reachable=true" in serial.read_bytes(),
                 300, procs, "Arti descriptor publication")
            mark(f"published{index}")
            stop(vm)
            vm = None
            if reference:
                routes[f"stopped{index}"] = check_routes(out, f"stopped{index}", (0, 5, 7, 8))
                mark(f"without_broker{index}")
            verify_disk(work, build / "asterinas", disk, identity, index)
            mark(f"disk{index}")
        require(data.poll() is None, "hub exited")
        report = {"role": "servers-only", "guest_root_sha256": sha(root), "kernel_sha256": sha(kernel),
                  "broker_sha256": sha(build / "asterinas"), "hub_sha256": sha(hub),
                  "manifest_pin": pin, "elapsed_seconds": events, "generations": generations,
                  "devices": count, "reference_route_counts": routes, "onion_identity_reused": True, "offline_ext2_check": True,
                  "external_data_path_tested": False, "android_client_tested": False}
        (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    finally:
        stop(vm)
        stop(data)


if __name__ == "__main__":
    os.umask(0o077)
    require(os.getuid() == 0 and Path("/proc/self/uid_map").read_text().split()[-1] == "1"
            and "10.0.2.2/24" in run("ip", "-4", "addr", "show", "guest")
            and "uplink" in run("ip", "-4", "route", "show", "default"), "isolated lab required")
    require("CapEff:\t0000000000000000" in Path("/proc/self/status").read_text(), "drop capabilities first")
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        exercise(Path(tmp), *[Path(x) for x in sys.argv[1:6]], sys.argv[6])
