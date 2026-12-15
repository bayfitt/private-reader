#!/usr/bin/env python3
"""Mint one private, disposable test APK and the matching broker image seed."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import zipfile

run = runpy.run_path(str(Path(__file__).with_name("android_kit.py")))["run"]


def check(value, message):
    if not value:
        raise RuntimeError(message)


def provision(kit, build, mint, golden, script):
    os.umask(0o077)
    kit.mkdir(mode=0o700)
    admin, probe = build / "asterinas", build / "arti-probe"
    keys, broker, root = kit / "keys", kit / "reader", kit / "root"
    shutil.copyfile(golden, kit / "golden.json")
    run(mint, "new-root", root)
    node = run(admin, "hub-init", keys)
    run(admin, "init", broker)
    initial = run(mint, "new-discovery", kit / "provision.auth")
    config = broker / "config.json"
    config.write_text(json.dumps({
        "hub_key": node, "endpoint": "192.0.2.20:51820",
        "sync_bind": "10.0.2.15:9000", "sync_hub": "10.0.2.2:51820", "discovery": [initial],
    }))
    run(admin, "pair-hub", broker, keys)
    run(admin, "check-pair", broker, keys)
    run(probe, "provision-onion", broker)
    env = dict(os.environ, GPU_READER_ABI="x86_64", GPU_READER_MINT=str(mint),
               READER_STUN_SERVERS="192.0.2.5:3478,[2001:db8:421::5]:3478")
    endpoints = ["[2001:db8:421::1]:51820", "192.0.2.20:51820"]
    subprocess.run([script, admin, broker, root, "1", kit / "x86_64", *endpoints], env=env, check=True)
    apk, = (kit / "x86_64").glob("*.apk")
    with zipfile.ZipFile(apk) as z:
        data = z.read("assets/bootstrap.json")
        check(data == (kit / "x86_64/bootstrap.json").read_bytes(), "asset mismatch")
        bundle = json.loads(data)
        check(bundle["max_uses"] == 1 and bundle["token"], "single-use token required")
        serial = hashlib.sha256(("reader-" + bundle["token"]).encode("ascii")).hexdigest()[:24].upper()
        check(bundle["serial"] == serial and apk.name.endswith("-" + serial + ".apk"), "serial mismatch")
        # Neither the private lab listener nor the public IPv4 NAT port 52777
        # is in the signed static address list. Only the broker may add them.
        check(bundle["endpoints"] == endpoints, "unexpected static address")
    cfg = json.loads(config.read_text())
    check(len(cfg["discovery"]) == 2 and cfg["discovery"][0] == initial, "discovery enrollment")
    cfg["discovery"] = cfg["discovery"][1:]
    config.write_text(json.dumps(cfg))
    run(admin, "check", broker)
    run(admin, "pack-raw", broker, kit / "reader.slots")
    subprocess.run([script.parent / "tests/wire-android/build.sh", kit / "golden.json",
                    kit / "check.apk"], env=env, check=True)
    print("Test APK issued. Broker snapshot sealed for isolated use.")


if __name__ == "__main__":
    provision(*(Path(p).resolve() for p in sys.argv[1:]))
