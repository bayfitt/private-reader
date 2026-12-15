#!/usr/bin/env python3
"""Safe local tests for Asterinas deployment preparation (synthetic inputs only)."""

import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import stat
import struct
import tempfile
import unittest
from unittest import mock
import zlib


HERE = Path(__file__).resolve().parent
PROJECT_ROOT = HERE.parents[2]
SCRATCH = PROJECT_ROOT / "reader-control-hardening/artifacts/server419/deploy-scratch"
SPEC = importlib.util.spec_from_file_location("asterinas_prepare", HERE / "prepare.py")
DEPLOY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(DEPLOY)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def put(path, data, mode=0o600):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.write_bytes(data)
    os.chmod(path, mode)


def create_slots(path):
    payload = b"synthetic postcard payload for envelope tests"
    prefix = bytearray(DEPLOY.SLOT_PREFIX)
    prefix[:8] = DEPLOY.SLOT_MAGIC
    prefix[8:16] = (1).to_bytes(8, "little")
    prefix[16:24] = len(payload).to_bytes(8, "little")
    prefix[24:56] = hashlib.sha256(payload).digest()
    prefix[56:60] = (zlib.crc32(prefix[:56]) & 0xffffffff).to_bytes(4, "little")
    header = bytes(prefix) + bytes(DEPLOY.SECTOR - len(prefix))
    padded = payload + bytes(DEPLOY.SECTOR - len(payload))
    with path.open("xb") as stream:
        stream.truncate(DEPLOY.SLOT_SIZE)
        stream.seek(0)
        stream.write(header)
        stream.write(padded)
    os.chmod(path, 0o600)


class DeployPreparationTests(unittest.TestCase):
    def setUp(self):
        if not SCRATCH.is_dir() or SCRATCH.is_symlink() or SCRATCH.stat().st_mode & 0o077:
            self.fail("expected the designated private server419 scratch directory")
        self.temp = Path(tempfile.mkdtemp(prefix="unit-", dir=SCRATCH))
        os.chmod(self.temp, 0o700)
        self.addCleanup(shutil.rmtree, self.temp, ignore_errors=True)
        self.real_run_quiet = DEPLOY.run_quiet
        self.candidate = self.temp / "candidate"
        self.image = self.candidate / "image"
        self.gate = self.candidate / "release-test"
        (self.image / "bin").mkdir(mode=0o755, parents=True)
        self.gate.mkdir(mode=0o755)
        self.broker = self.image / "bin/headscale_mini"
        fake_cli = b'''#!/usr/bin/env python3
import json, os, pathlib, sys
args = sys.argv[1:]
if args[0] == "unpack-raw":
    root = pathlib.Path(args[2]) / "reader"
    root.mkdir(mode=0o700, parents=True)
    config = {"sync_bind": os.environ.get("TEST_SYNC_BIND", "10.0.2.15:9000"),
              "sync_hub": os.environ.get("TEST_SYNC_HUB", "10.0.2.2:51820")}
    (root / "config.json").write_text(json.dumps(config))
elif args[0] == "check":
    sys.exit(0)
else:
    sys.exit(2)
'''
        put(self.broker, fake_cli, 0o755)
        for name, data in (
            ("firecracker", b"synthetic pinned firecracker\n"),
            ("jailer", b"synthetic pinned jailer\n"),
        ):
            put(self.image / "bin" / name, data, 0o755)
        put(self.image / "vmlinux", b"synthetic pinned puzzle kernel\n", 0o444)
        put(self.image / "initramfs.cpio.gz", b"synthetic initramfs\n", 0o444)
        names = ["bin/firecracker", "bin/headscale_mini", "bin/jailer", "vmlinux", "initramfs.cpio.gz"]
        image_sums = "".join(f"{sha(self.image / name)}  {name}\n" for name in names).encode()
        put(self.image / "SHA256SUMS", image_sums, 0o444)
        # The committed reference has stale broker/kernel/initramfs rows.
        reference = "".join(
            f"{sha(self.image / name) if name in ('bin/firecracker', 'bin/jailer') else '0' * 64}  {name}\n"
            for name in names
        ).encode()
        self.reference = self.temp / "reference.sha256"
        put(self.reference, reference, 0o444)

        self.kernel = self.image / "vmlinux"
        manifest = b"synthetic PuzzleFS manifest\n"
        manifest_sha = hashlib.sha256(manifest).hexdigest()
        root = struct.pack("<8sIIQQ32s", b"PZFS_BLK", 1, 0, 64, len(manifest), bytes.fromhex(manifest_sha)) + manifest
        put(self.gate / "rootfs.pzfs", root, 0o444)
        put(self.gate / "manifest.sha256", (manifest_sha + "\n").encode(), 0o444)
        self.slots = self.temp / "reader.slots"
        create_slots(self.slots)
        self.relays = self.temp / "relays.txt"
        put(self.relays, b"1.1.1.1 9001\n8.8.8.8 443\n", 0o600)
        self.pins_path = self.temp / "pins.json"
        self.pins = {
            "schema": 1,
            "kernel_sha256": sha(self.kernel),
            "rootfs_sha256": sha(self.gate / "rootfs.pzfs"),
            "manifest_sha256": manifest_sha,
            "broker_sha256": sha(self.broker),
        }
        put(self.pins_path, json.dumps(self.pins).encode(), 0o600)
        report = {
            "boots": 7, "ext2_check": True, "replacement_rejected": True,
            "snapshot_bytes_preserved": True, "manifest_tamper_rejected": True,
            "kernel_sha256": self.pins["kernel_sha256"],
            "root_sha256": self.pins["rootfs_sha256"],
            "manifest_sha256": self.pins["manifest_sha256"],
            "broker_sha256": self.pins["broker_sha256"],
        }
        put(self.gate / "root-checks.json", json.dumps(report).encode(), 0o444)
        self.pins["gate_sha256"] = sha(self.gate / "root-checks.json")
        put(self.pins_path, json.dumps(self.pins).encode(), 0o600)
        self.args = type("Args", (), {
            "candidate": self.candidate,
            "pins": self.pins_path,
            "broker_cli": self.broker,
            "slots": self.slots,
            "relay_allowlist": self.relays,
            "output": self.temp / "prepared",
            "instance_id": 15,
            "namespace": "reader-15",
            "tap": "guest",
            "uplink": "uplink",
        })()

    def fake_ext2_tools(self):
        def command(argv, cwd=None):
            executable = Path(argv[0]).name
            if len(argv) > 1 and argv[1] in ("unpack-raw", "check"):
                return self.real_run_quiet(argv, cwd=cwd)
            if executable in ("mke2fs", "e2fsck", "debugfs"):
                if executable == "debugfs" and argv[1:3] == ["-R", "dump /reader.slots reader.slots"]:
                    shutil.copyfile(self.slots, Path(cwd) / "reader.slots")
                return ""
            raise AssertionError(f"unexpected external command: {executable}")
        return command

    def test_preflight_emits_matching_one_nic_config_and_policy(self):
        with mock.patch.object(DEPLOY, "run_quiet", side_effect=self.fake_ext2_tools()), \
             mock.patch.object(DEPLOY, "debugfs_bmap", return_value=1):
            out = DEPLOY.prepare_bundle(self.args, preflight=True, reference=self.reference)
        self.assertTrue((out / "bundle.json").is_file())
        metadata = json.loads((out / "bundle.json").read_text())
        self.assertTrue(metadata["preflight_only"])
        self.assertFalse((out / "launch.sh").exists())
        self.assertEqual((out / "state.ext2").stat().st_size, 80 * 1024 * 1024)
        config = json.loads((out / "firecracker.json").read_text())
        self.assertEqual(config["boot-source"]["kernel_image_path"], "vmlinux")
        self.assertIn("root=/dev/vda rootfstype=puzzlefs ro init=/init", config["boot-source"]["boot_args"])
        self.assertIn("hsm.raw=1 hsm.state=/dev/reader-slots hsm.smoke=0", config["boot-source"]["boot_args"])
        self.assertIn("hsm.ip=10.0.2.15", config["boot-source"]["boot_args"])
        self.assertEqual(config["drives"][0]["path_on_host"], "state.ext2")
        self.assertFalse(config["drives"][0]["is_read_only"])
        self.assertEqual(config["drives"][1]["path_on_host"], "rootfs.pzfs")
        self.assertTrue(config["drives"][1]["is_read_only"])
        self.assertEqual(config["network-interfaces"][0]["guest_mac"], "06:00:ac:10:00:0f")
        policy = (out / "policy.nft").read_text()
        self.assertIn("1.1.1.1 . 9001", policy)
        self.assertIn("8.8.8.8 . 443", policy)
        self.assertIn("udp sport 9000 udp dport 51820", policy)
        self.assertIn("policy drop", policy)

    def test_rejects_pin_and_one_nic_config_mismatch_without_output(self):
        bad = dict(self.pins)
        bad["kernel_sha256"] = "0" * 64
        put(self.pins_path, json.dumps(bad).encode(), 0o600)
        with self.assertRaises(DEPLOY.DeployError):
            DEPLOY.prepare_bundle(self.args, preflight=True, reference=self.reference)
        self.assertFalse(self.args.output.exists())
        put(self.pins_path, json.dumps(self.pins).encode(), 0o600)
        with mock.patch.dict(os.environ, {"TEST_SYNC_HUB": "10.20.0.2:51820"}), \
             mock.patch.object(DEPLOY, "run_quiet", side_effect=self.fake_ext2_tools()), \
             mock.patch.object(DEPLOY, "debugfs_bmap", return_value=1):
            with self.assertRaises(DEPLOY.DeployError):
                DEPLOY.prepare_bundle(self.args, preflight=True, reference=self.reference)
        self.assertFalse(self.args.output.exists())

    def test_slot_envelope_and_allowlist_fail_closed(self):
        self.assertEqual(DEPLOY.inspect_slots(self.slots), [1])
        empty = self.temp / "blank.slots"
        with empty.open("xb") as stream:
            stream.truncate(DEPLOY.SLOT_SIZE)
        os.chmod(empty, 0o600)
        with self.assertRaises(DEPLOY.DeployError):
            DEPLOY.inspect_slots(empty)
        bad = self.temp / "bad-relays"
        put(bad, b"10.0.0.1 9001\n", 0o600)
        with self.assertRaises(DEPLOY.DeployError):
            DEPLOY.relay_rows(bad)
        put(bad, b"example.org 9001\n", 0o600)
        with self.assertRaises(DEPLOY.DeployError):
            DEPLOY.relay_rows(bad)

    @unittest.skipUnless(all(path.is_file() for path in DEPLOY.E2TOOLS.values()), "e2fsprogs unavailable")
    def test_ext2_volume_round_trips_the_prepacked_snapshot(self):
        work = self.temp / "real-ext2"
        work.mkdir(mode=0o700)
        state = work / "state.ext2"
        DEPLOY.create_ext2_state(self.slots, state, work)
        dump = work / "roundtrip.slots"
        DEPLOY.run_quiet([
            str(DEPLOY.E2TOOLS["debugfs"]), "-R", "dump /reader.slots roundtrip.slots",
            str(state.resolve(strict=True)),
        ], cwd=work)
        os.chmod(dump, 0o600)
        self.assertEqual(sha(dump), sha(self.slots))
        self.assertEqual(dump.stat().st_size, DEPLOY.SLOT_SIZE)
        self.assertEqual(DEPLOY.inspect_slots(dump), [1])

    @unittest.skipUnless(all(path.is_file() for path in DEPLOY.E2TOOLS.values()), "e2fsprogs unavailable")
    def test_offline_extract_reads_checked_disk_from_other_working_directory(self):
        bundle = self.temp / "bundle with spaces"
        bundle.mkdir(mode=0o700)
        work = self.temp / "build work"
        work.mkdir(mode=0o700)
        state = bundle / "state.ext2"
        DEPLOY.create_ext2_state(self.slots, state, work)
        put(bundle / "state.lock", b"", 0o600)
        put(bundle / "launch.sh", b"#!/bin/sh\n", 0o700)
        put(bundle / "bundle.json", json.dumps({
            "schema": 1, "preflight_only": False,
            "broker_sha256": sha(self.broker),
            "sync_bind": DEPLOY.SYNC_BIND, "sync_hub": DEPLOY.SYNC_HUB,
        }).encode())
        out = DEPLOY.extract_stopped(bundle, self.temp / "offline path", self.broker,
                                     backup=False, stopped=True)
        self.assertEqual(sha(out / "reader.slots"), sha(self.slots))
        self.assertTrue((out / "reader/config.json").is_file())

    def test_offline_extract_requires_stopped_lock_and_validates_contents(self):
        bundle = self.temp / "stopped-bundle"
        bundle.mkdir(mode=0o700)
        state = bundle / "state.ext2"
        with state.open("xb") as stream:
            stream.truncate(DEPLOY.STATE_IMAGE_SIZE)
        os.chmod(state, 0o600)
        lock = bundle / "state.lock"
        put(lock, b"", 0o600)
        put(bundle / "launch.sh", b"#!/bin/sh\n", 0o700)
        put(bundle / "bundle.json", json.dumps({
            "schema": 1, "preflight_only": False,
            "broker_sha256": sha(self.broker),
            "sync_bind": DEPLOY.SYNC_BIND, "sync_hub": DEPLOY.SYNC_HUB,
        }).encode())
        busy_fd = os.open(lock, os.O_RDWR)
        fcntl.flock(busy_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            with self.assertRaises(DEPLOY.DeployError):
                DEPLOY.extract_stopped(bundle, self.temp / "busy", self.broker,
                                       backup=False, stopped=True)
        finally:
            fcntl.flock(busy_fd, fcntl.LOCK_UN)
            os.close(busy_fd)
        with mock.patch.object(DEPLOY, "run_quiet", side_effect=self.fake_ext2_tools()):
            out = DEPLOY.extract_stopped(bundle, self.temp / "offline", self.broker,
                                         backup=True, stopped=True)
        self.assertEqual(sha(out / "reader.slots"), sha(self.slots))
        self.assertTrue((out / "state.ext2").is_file())
        self.assertTrue((out / "reader/config.json").is_file())
        self.assertEqual(stat.S_IMODE((out / "reader/config.json").stat().st_mode), 0o600)
        self.assertTrue((out / "SHA256SUMS").is_file())


if __name__ == "__main__":
    unittest.main(verbosity=2)
